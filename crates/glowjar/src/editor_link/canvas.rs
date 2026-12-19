//! The canvas and the editor following each other (RFC-0077 §4, §8): the
//! editor's buffers drawn in the previews, its cursor selecting the element
//! written under it, and a selection made on the canvas shown in the editor.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use byard_core::inspect::{ElementKey, FrameRecord};

use super::{EditorLink, Heard, Subscription};
use crate::canvas::PreviewHost;
use crate::canvas::pick;
use crate::canvas::selection::Selection;

/// The project the canvas shows, shared by the controller (which sets it)
/// and what follows the editor (which reads it).
pub type Shown = Arc<Mutex<Option<Arc<Path>>>>;

/// The id of `path` in the project at `root`: its parts from the root
/// joined with `/`, as the Project tool window and a frame record name it.
#[must_use]
pub fn id_in(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The innermost element of `record` written in the project file `file`
/// (by its id) whose span holds byte `offset` (its end included, where a
/// cursor after `)` stands): the shortest span, and of two as short the
/// later in paint order, which is the inner.
#[must_use]
pub fn element_at(record: &FrameRecord, file: &str, offset: usize) -> Option<ElementKey> {
    let offset = u32::try_from(offset).ok()?;
    record
        .elements
        .iter()
        .enumerate()
        .filter(|(_, e)| e.span.start <= offset && offset <= e.span.end)
        .filter(|(_, e)| pick::file_of(record, e) == Some((file, true)))
        .min_by_key(|(at, e)| (e.span.end - e.span.start, std::cmp::Reverse(*at)))
        .map(|(_, e)| e.key)
}

/// Selects the element written at byte `offset` of `path`: in the cell
/// selected now if it draws one, else in the first cell that does.
pub fn select_at(
    host: &PreviewHost,
    selection: &Selection,
    root: &Path,
    path: &Path,
    offset: usize,
) {
    let Some(file) = id_in(root, path) else {
        return;
    };
    let selected = selection.get().cell;
    let mut cells: Vec<String> = host.state().cells.into_iter().map(|c| c.id).collect();
    if let Some(at) = cells.iter().position(|c| *c == selected) {
        let first = cells.remove(at);
        cells.insert(0, first);
    }
    for cell in cells {
        let found = host
            .read_record(&cell, |record| element_at(record, &file, offset))
            .flatten();
        if let Some(key) = found {
            selection.select_by_editor(&cell, key);
            return;
        }
    }
}

/// Where the element `key` of `cell` is written: its project file's path
/// under `root`, and its bytes there.
#[must_use]
pub fn written_at(
    host: &PreviewHost,
    root: &Path,
    cell: &str,
    key: ElementKey,
) -> Option<(PathBuf, usize, usize)> {
    host.read_record(cell, |record| {
        let element = pick::by_key(record, key)?;
        let (file, project) = pick::file_of(record, element)?;
        project.then(|| {
            (
                root.join(file),
                element.span.start as usize,
                element.span.end as usize,
            )
        })
    })
    .flatten()
}

/// Has the canvas follow the editor through `link`: its buffers drawn in
/// the previews of the project `shown`, and its cursor selecting what it is
/// in. Holds `host` and `selection` weakly, so the canvas goes when its
/// controller does.
#[must_use]
pub fn follow_editor(
    link: &EditorLink,
    host: &Arc<PreviewHost>,
    selection: &Arc<Selection>,
    shown: Shown,
) -> Subscription {
    let host: Weak<PreviewHost> = Arc::downgrade(host);
    let selection: Weak<Selection> = Arc::downgrade(selection);
    link.subscribe(Arc::new(move |heard| {
        let Some(root) = shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
        else {
            return;
        };
        let Some(host) = host.upgrade() else {
            return;
        };
        match heard {
            Heard::Buffer { path, text } => {
                if let Some(id) = id_in(&root, path) {
                    host.draw_buffer(&id, text.as_ref().map(Arc::clone));
                }
            }
            Heard::Cursor { path, offset, .. } => {
                if let Some(selection) = selection.upgrade() {
                    select_at(&host, &selection, &root, path, *offset);
                }
            }
            Heard::Show { .. } | Heard::Status | Heard::Diagnostics { .. } => {}
        }
    }))
}

/// Shows each element selected on the canvas in the editor, without the
/// focus, until the selection goes. A selection the editor's cursor made is
/// not shown back.
pub async fn show_selections(
    link: Weak<EditorLink>,
    host: Weak<PreviewHost>,
    selection: Arc<Selection>,
    shown: Shown,
) {
    let mut changes = selection.changes();
    let mut last: Option<(String, ElementKey)> = None;
    while changes.changed().await.is_ok() {
        let now = selection.get();
        let primary = now.primary().map(|key| (now.cell.clone(), key));
        if primary == last {
            // The hover, an aim, a refusal: not a new selection.
            continue;
        }
        last.clone_from(&primary);
        let (Some((cell, key)), false) = (primary, now.by_editor) else {
            continue;
        };
        let Some(root) = shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
        else {
            continue;
        };
        let (Some(link), Some(host)) = (link.upgrade(), host.upgrade()) else {
            return;
        };
        if let Some((path, start, end)) = written_at(&host, &root, &cell, key) {
            // With no editor connected there is nothing to show it in; a
            // selection never opens one.
            let _ = link.reveal(&path, start, end, false, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use byard_core::inspect::{
        Dictionary, FileSpan, ROOT, RecordedElement, SourceFile, SourceOrigin, TextRef,
    };

    use super::*;

    fn element(uid: u32, parent: u32, file: u32, start: u32, end: u32) -> RecordedElement {
        RecordedElement {
            key: ElementKey(u64::from(uid)),
            uid,
            parent,
            inst: 0,
            kind: 0,
            span: FileSpan { file, start, end },
            rect: [0.0; 4],
            text: TextRef::default(),
            row: None,
        }
    }

    #[test]
    fn the_cursor_picks_the_innermost_element_of_its_file() {
        let record = FrameRecord {
            frame: 1,
            viewport: [100.0, 100.0],
            elements: vec![
                element(1, ROOT, 0, 10, 90),
                element(2, 1, 0, 20, 40),
                element(3, 1, 0, 50, 80),
                // The same span drawn twice (a `for`'s items): the later.
                element(4, 1, 0, 20, 40),
                // Another file, and a package's.
                element(5, 1, 1, 0, 200),
                element(6, 1, 2, 25, 30),
            ],
            text: String::new(),
            dictionary: Some(Arc::new(Dictionary {
                generation: 1,
                files: vec![
                    SourceFile {
                        path: "src/main.byd".into(),
                        origin: SourceOrigin::Project,
                    },
                    SourceFile {
                        path: "src/parts.byd".into(),
                        origin: SourceOrigin::Project,
                    },
                    SourceFile {
                        path: "src/main.byd".into(),
                        origin: SourceOrigin::Package("kit".into()),
                    },
                ],
                names: vec!["Column".into()],
                instances: Vec::new(),
            })),
        };
        assert_eq!(element_at(&record, "src/main.byd", 25), Some(ElementKey(4)));
        assert_eq!(element_at(&record, "src/main.byd", 40), Some(ElementKey(4)));
        assert_eq!(element_at(&record, "src/main.byd", 60), Some(ElementKey(3)));
        assert_eq!(element_at(&record, "src/main.byd", 45), Some(ElementKey(1)));
        assert_eq!(element_at(&record, "src/main.byd", 95), None);
        assert_eq!(
            element_at(&record, "src/parts.byd", 95),
            Some(ElementKey(5))
        );
    }

    #[test]
    fn a_path_is_named_from_its_projects_root() {
        let root = Path::new("/p/shop");
        assert_eq!(
            id_in(root, Path::new("/p/shop/src/main.byd")).as_deref(),
            Some("src/main.byd")
        );
        assert_eq!(id_in(root, Path::new("/p/other/a.byd")), None);
        assert_eq!(id_in(root, root), None);
    }
}
