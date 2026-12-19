//! What the window shows of the editor link, and what the editor asks of
//! the window: the status bar's item, a file to show, the cursor to follow
//! in the code view.

use std::sync::Arc;

use super::{EditorLink, Heard, LinkStatus};
use crate::editor_link::canvas::id_in;

/// The editor link as the window reads it. A request counts up, so the
/// window acts on each once, even when two ask for the same place.
#[derive(Debug, Clone, Default, PartialEq, Eq, byard::IntoHostValue)]
pub struct LinkView {
    /// The connection.
    pub status: LinkStatus,
    /// The file the editor asked Glowjar to show, by its id, or empty.
    pub show: String,
    /// Its line, from 1.
    #[host(rename = "showLine")]
    pub show_line: i64,
    /// How many times the editor asked.
    pub shows: i64,
    /// The file the editor's cursor is in, by its id, or empty.
    pub cursor: String,
    /// The cursor's line, from 1.
    #[host(rename = "cursorLine")]
    pub cursor_line: i64,
    /// Its column, from 1.
    #[host(rename = "cursorColumn")]
    pub cursor_column: i64,
    /// How many times it moved.
    pub moves: i64,
}

/// The view of `link`, now and each time it changes. Without a link, one
/// view that says no editor is connected.
pub fn stream(link: Option<Arc<EditorLink>>) -> impl byard::Stream<Item = LinkView> {
    byard::feed(move |tx| async move {
        let mut view = LinkView::default();
        let Some(link) = link else {
            let _ = tx.send(view).await;
            return;
        };
        let (heard_tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
        // A buffer's text is the canvas's business, not the window's.
        let _subscription = link.subscribe(Arc::new(move |h: &Heard| {
            if !matches!(h, Heard::Buffer { .. }) {
                let _ = heard_tx.send(h.clone());
            }
        }));
        view.status = link.status();
        if tx.send(view.clone()).await.is_err() {
            return;
        }
        while let Some(first) = heard.recv().await {
            let mut next = Some(first);
            // What came together is shown together: the newest cursor.
            while let Some(h) = next {
                take(&link, &mut view, h);
                next = heard.try_recv().ok();
            }
            if tx.send(view.clone()).await.is_err() {
                return;
            }
        }
    })
}

fn take(link: &EditorLink, view: &mut LinkView, heard: Heard) {
    let root = link.project();
    let id = |path: &std::path::Path| root.as_deref().and_then(|r| id_in(r, path));
    match heard {
        Heard::Show { path, line } => {
            if let Some(file) = id(&path) {
                view.show = file;
                view.show_line = i64::from(line);
                view.shows += 1;
            }
        }
        Heard::Cursor {
            path, line, column, ..
        } => {
            if let Some(file) = id(&path) {
                view.cursor = file;
                view.cursor_line = i64::from(line);
                view.cursor_column = i64::from(column);
                view.moves += 1;
            }
        }
        Heard::Status => view.status = link.status(),
        Heard::Buffer { .. } | Heard::Diagnostics { .. } => {}
    }
}
