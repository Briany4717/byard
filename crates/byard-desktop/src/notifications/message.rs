//! The call another program sends a notification with, read as the
//! specification has it and no larger than RFC-0083 §13 allows.

use std::time::Duration;

use byard_dbus::{Fault, Value};

use super::looks::{Looks, Pixels, Source};
use super::shelf::{Arrived, Card, Lasting};
use super::{NotificationAction, Urgency, text};
use crate::icons::Channels;

/// The longest title, name or label.
const LINE: usize = 512;

/// The longest text of a notification.
const BODY: usize = 4096;

/// The most actions one has.
const ACTIONS: usize = 16;

/// The longest key of an action, in bytes. A key goes back as it came, so a
/// longer one cannot be cut.
const KEY: usize = 512;

/// What `sender` says with the `arguments` of `Notify`, which came `at`.
pub(super) fn read(sender: &str, arguments: Vec<Value>, at: String) -> Result<Arrived, Fault> {
    let wrong = || Fault::arguments("Notify takes susssasa{sv}i");
    let Ok(arguments) = <[Value; 8]>::try_from(arguments) else {
        return Err(wrong());
    };
    let [
        Value::Str(app),
        Value::Uint32(replaces),
        Value::Str(icon),
        Value::Str(summary),
        Value::Str(body),
        actions,
        hints,
        Value::Int32(expire),
    ] = arguments
    else {
        return Err(wrong());
    };
    let (Some(actions), Some(hints)) = (texts(actions), hints.into_entries()) else {
        return Err(wrong());
    };
    let hints = Hints::read(hints);

    let app_id = hints.desktop_entry.map(|id| {
        let id = text::line(&id, LINE);
        let short = id.strip_suffix(".desktop").map(String::from);
        short.unwrap_or(id)
    });
    let app_id = app_id.filter(|id| !id.is_empty());
    let mut app = text::line(&app, LINE);
    if app.is_empty()
        && let Some(id) = &app_id
    {
        app.push_str(id);
    }

    let looks = Looks {
        icon: [Some(icon.as_str()), app_id.as_deref()]
            .into_iter()
            .flatten()
            .filter_map(Source::named)
            .collect(),
        image: [
            hints.image.map(Source::Pixels),
            hints.image_path.and_then(|path| Source::named(&path)),
            hints.icon.map(Source::Pixels),
        ]
        .into_iter()
        .flatten()
        .collect(),
    };
    let Actions {
        buttons,
        default,
        answer,
    } = Actions::read(actions, hints.action_icons);

    Ok(Arrived {
        replaces,
        tag: hints.tag,
        looks,
        lasting: match u64::try_from(expire) {
            Err(_) => Lasting::Unsaid,
            Ok(0) => Lasting::Always,
            Ok(time) => Lasting::For(Duration::from_millis(time)),
        },
        transient: hints.transient,
        card: Card {
            sender: sender.into(),
            summary: text::line(&summary, LINE),
            body: text::body(&body, BODY),
            urgency: hints.urgency,
            category: hints.category,
            actions: buttons,
            at,
            progress: hints.progress,
            // The words may be there without a field for them.
            reply: answer.map(|label| hints.placeholder.unwrap_or(label)),
            default,
            resident: hints.resident,
            app,
            app_id,
        },
    })
}

/// The texts of an array of them.
fn texts(value: Value) -> Option<Vec<String>> {
    let items = value.into_items()?;
    items
        .into_iter()
        .map(|item| match item {
            Value::Str(text) => Some(text),
            _ => None,
        })
        .collect()
}

struct Actions {
    /// Those to show, in their order.
    buttons: Vec<NotificationAction>,
    /// Whether there is one for a click on the card.
    default: bool,
    /// The label of the one that takes an answer.
    answer: Option<String>,
}

impl Actions {
    /// `list` has a key and a label for each, one after the other.
    fn read(list: Vec<String>, icons: bool) -> Self {
        let mut read = Self {
            buttons: Vec::new(),
            default: false,
            answer: None,
        };
        let mut list = list.into_iter();
        // A key at the end with no label is half an action, and is left out.
        while let (Some(id), Some(label)) = (list.next(), list.next()) {
            match id.as_str() {
                "default" => read.default = true,
                "inline-reply" => read.answer = Some(text::line(&label, LINE)),
                _ => {
                    let known = read.buttons.iter().any(|action| action.id == id);
                    if known || id.len() > KEY || read.buttons.len() == ACTIONS {
                        continue;
                    }
                    let icon = match Source::named(&id) {
                        Some(Source::Icon(icon)) if icons => Some(icon),
                        _ => None,
                    };
                    let label = text::line(&label, LINE);
                    read.buttons.push(NotificationAction { id, label, icon });
                }
            }
        }
        read
    }
}

/// The hints this service knows. One with another type than its own is left
/// out, and so is one nobody told it of.
#[derive(Default)]
struct Hints {
    action_icons: bool,
    category: String,
    desktop_entry: Option<String>,
    image: Option<Pixels>,
    image_path: Option<String>,
    /// `icon_data`, which is tried after the others.
    icon: Option<Pixels>,
    placeholder: Option<String>,
    progress: Option<f64>,
    resident: bool,
    tag: Option<String>,
    transient: bool,
    urgency: Urgency,
}

impl Hints {
    fn read(entries: Vec<(Value, Value)>) -> Self {
        let mut hints = Self::default();
        for (key, value) in entries {
            let Some(key) = key.as_str() else { continue };
            // Some programs send 1 for `true`.
            let is_on = |value: &Value| {
                let number = || value.as_int().map(|number| number != 0);
                value.as_bool().or_else(number).unwrap_or_default()
            };
            match key {
                "action-icons" => hints.action_icons = is_on(&value),
                "category" => {
                    hints.category = text::line(value.as_str().unwrap_or_default(), LINE);
                }
                "desktop-entry" => hints.desktop_entry = value.into_string(),
                // The second and the third are what earlier versions of the
                // specification call the first.
                "image-data" | "image_data" => {
                    hints.image = pixels(value).or(hints.image);
                }
                "icon_data" => hints.icon = pixels(value),
                "image-path" | "image_path" => {
                    hints.image_path = value.into_string().or(hints.image_path);
                }
                "resident" => hints.resident = is_on(&value),
                "transient" => hints.transient = is_on(&value),
                "urgency" => {
                    hints.urgency = match value.as_int() {
                        Some(0) => Urgency::Low,
                        Some(2) => Urgency::Critical,
                        _ => Urgency::Normal,
                    };
                }
                "value" => {
                    #[allow(clippy::cast_precision_loss, reason = "it is a part of a hundred")]
                    let number = || value.as_int().map(|number| number as f64);
                    let number = value.as_double().or_else(number);
                    let number = number.filter(|number| number.is_finite());
                    hints.progress = number.map(|number| (number / 100.0).clamp(0.0, 1.0));
                }
                "x-canonical-private-synchronous" | "x-dunst-stack-tag" => {
                    let tag = value.into_string();
                    hints.tag = tag.filter(|tag| !tag.is_empty() && tag.len() <= KEY);
                }
                "x-kde-reply-placeholder-text" => {
                    let words = text::line(value.as_str().unwrap_or_default(), LINE);
                    hints.placeholder = Some(words).filter(|words| !words.is_empty());
                }
                _ => {}
            }
        }
        hints
    }
}

/// The picture of `(iiibiiay)`: width, height, bytes in a row, whether it has
/// alpha, bits of a channel, channels, and the rows.
fn pixels(value: Value) -> Option<Pixels> {
    let fields = <[Value; 7]>::try_from(value.into_items()?).ok()?;
    let [width, height, stride, alpha, bits, channels, data] = fields;
    let channels = match (alpha.as_bool()?, bits.as_int()?, channels.as_int()?) {
        (true, 8, 4) => Channels::Rgba,
        (false, 8, 3) => Channels::Rgb,
        _ => return None,
    };
    let size = [width.as_int()?, height.as_int()?, stride.as_int()?];
    Pixels::new(size, channels, data.into_bytes()?)
}

#[cfg(test)]
#[path = "message_tests.rs"]
mod tests;
