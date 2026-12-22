//! The pointer's picture, by the name CSS has for it.

use byard_core::CursorIcon;

/// The CSS `cursor` of `icon`.
pub(crate) const fn css(icon: CursorIcon) -> &'static str {
    match icon {
        CursorIcon::Default => "default",
        CursorIcon::Pointer => "pointer",
        CursorIcon::Text => "text",
        CursorIcon::VerticalText => "vertical-text",
        CursorIcon::Crosshair => "crosshair",
        CursorIcon::Move => "move",
        CursorIcon::Grab => "grab",
        CursorIcon::Grabbing => "grabbing",
        CursorIcon::NotAllowed => "not-allowed",
        CursorIcon::Wait => "wait",
        CursorIcon::Progress => "progress",
        CursorIcon::Help => "help",
        CursorIcon::Copy => "copy",
        CursorIcon::Alias => "alias",
        CursorIcon::ZoomIn => "zoom-in",
        CursorIcon::ZoomOut => "zoom-out",
        CursorIcon::ResizeN => "n-resize",
        CursorIcon::ResizeS => "s-resize",
        CursorIcon::ResizeE => "e-resize",
        CursorIcon::ResizeW => "w-resize",
        CursorIcon::ResizeNe => "ne-resize",
        CursorIcon::ResizeNw => "nw-resize",
        CursorIcon::ResizeSe => "se-resize",
        CursorIcon::ResizeSw => "sw-resize",
        CursorIcon::ResizeEw => "ew-resize",
        CursorIcon::ResizeNs => "ns-resize",
        CursorIcon::ResizeNesw => "nesw-resize",
        CursorIcon::ResizeNwse => "nwse-resize",
        CursorIcon::ResizeCol => "col-resize",
        CursorIcon::ResizeRow => "row-resize",
        CursorIcon::None => "none",
    }
}
