//! Print the built-in element catalogue from the same definitions used by the checker.
//! Run with `cargo run -p byard-compiler --example element_reference`.

use byard_compiler::interp::intrinsics::{AttrClass, INTRINSIC_NAMES, PropType, lookup};

/// One line on what each element is for, in the reader's terms.
fn summary(name: &str) -> &'static str {
    match name {
        "Box" => "A rectangle: the base of every card, badge and surface.",
        "Column" => "Stacks its children vertically.",
        "Row" => "Lays its children out horizontally.",
        "Spacer" => "Empty space that grows to push its siblings apart.",
        "Text" => "A run of text, with typography, colour, wrapping and a line limit.",
        "Button" => "A pressable label. Comes with a padded, centred default look.",
        "TextField" => "Editable text, bound to a variable, with input method (IME) support.",
        "Toggle" => "An on/off switch bound to a `Bool`.",
        "Slider" => "Picks a number in a range by dragging.",
        "Checkbox" => "A checked/unchecked box bound to a `Bool`.",
        "RadioButton" => "One choice among several that share a value.",
        "Image" => "A raster image from a file, decoded off the main thread.",
        "ScrollView" => {
            "Scrolls content larger than itself, with snapping, pull-to-refresh and collapsing headers."
        }
        "VectorIcon" => {
            "An SVG icon, rendered as a signed distance field so it stays sharp at any size."
        }
        "Overlay" => "Content above everything else: dialogs, sheets, tooltips, dropdowns.",
        "Canvas" => "Immediate-style drawing: shapes, paths, strokes, gradients, text.",
        "Grid" => "A two-dimensional layout with row and column tracks.",
        "Clip" => "Clips its content to a rounded rectangle or a path.",
        "ZStack" => "Layers its children on top of each other.",
        "NavStack" => "A stack of screens with push and pop, history and transitions.",
        "NavHost" => "Tabs: one screen visible at a time, switched by a value.",
        "Window" => "A top-level application window.",
        "Panel" => "A desktop panel anchored to a screen.",
        "MenuBar" => "The application menu bar.",
        "Menu" => "A menu of commands.",
        "MenuItem" => "A command in a menu.",
        "Separator" => "A divider between groups of commands.",
        "ContextMenu" => "Commands available at the point of interaction.",
        "CodeEditor" => "Edits a document shared with the application.",
        _ => "",
    }
}

/// The type as it is written, for the attributes whose catalogue type is a
/// stand-in (a structured value validated when it is lowered).
fn written_type(prop: &str, ty: PropType) -> String {
    match prop {
        "gradient" => "gradient (`(from: …, to: …, angle: …)`, `kind: radial` or `conic`)".into(),
        "shadow" => {
            "shadow: `\"sm\"`, `\"md\"`, `\"lg\"`, or `(x:, y:, blur:, spread:, color:)`".into()
        }
        _ => type_name(ty),
    }
}

fn type_name(ty: PropType) -> String {
    match ty {
        PropType::Int => "`Int`".into(),
        PropType::Float => "`Float`".into(),
        PropType::Bool => "`Bool`".into(),
        PropType::Str => "`Str`".into(),
        PropType::Color => "colour".into(),
        PropType::Len => "length".into(),
        PropType::Typo => "type token".into(),
        PropType::Enum(values) => values
            .iter()
            .map(|v| format!("`{v}`"))
            .collect::<Vec<_>>()
            .join(" \\| "),
        PropType::WeightAxis => "weight (`thin` … `bold`, or `100`–`900`)".into(),
        PropType::FontFamily => "font family".into(),
        PropType::Class => "style class".into(),
        PropType::Vec2 => "`(x, y)`".into(),
        PropType::Angle => "angle (`90deg`, `1.5rad`)".into(),
        PropType::Fn => "callback".into(),
        PropType::Spring => "spring (`anim.spring(...)`)".into(),
        PropType::Variations => "named font axes".into(),
        PropType::Screen => "screen".into(),
        PropType::Exclusive => "boolean, ignore or pixel count".into(),
        PropType::Palette(keys) => format!("named colours ({})", keys.join(", ")),
        PropType::List => "list".into(),
    }
}

fn class_name(class: Option<AttrClass>) -> &'static str {
    match class {
        Some(AttrClass::Layout) => "layout",
        Some(AttrClass::Paint) => "paint",
        _ => "",
    }
}

fn main() -> Result<(), String> {
    println!("# Built-in elements\n");
    println!(
        "The Changes column distinguishes attributes that affect layout from those that only affect paint.\n"
    );
    for &name in INTRINSIC_NAMES {
        let el = lookup(name).ok_or_else(|| format!("Missing element {name}"))?;
        println!("## {name}");
        println!();
        println!("{}", summary(name));
        println!();
        let mut facts = Vec::new();
        if el.arity > 0
            && let Some(content) = el.content
        {
            facts.push(format!("Content: {}", type_name(content)));
        }
        facts.push(if el.children {
            "Children: yes".to_string()
        } else {
            "Children: no".to_string()
        });
        if el.focusable {
            facts.push("Focusable".to_string());
        }
        println!("{}", facts.join(" · "));
        println!();
        let mut props: Vec<(&str, PropType)> = el.properties().collect();
        props.sort_by_key(|(n, _)| *n);
        if !props.is_empty() {
            println!("| Attribute | Type | Changes |");
            println!("|---|---|---|");
            for (prop, ty) in props {
                println!(
                    "| `{prop}` | {} | {} |",
                    written_type(prop, ty),
                    class_name(el.property_class(prop))
                );
            }
            println!();
        }
        let mut events: Vec<&str> = el.events().collect();
        events.sort_unstable();
        if !events.is_empty() {
            println!(
                "**Events:** {}",
                events
                    .iter()
                    .map(|e| format!("`{e}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            println!();
        }
    }
    Ok(())
}
