//! Finding the elements of a preview's frame record (RFC-0078 §2,
//! "Selecting"): the one under a point, one by its key, and its family.
//!
//! A record lists every drawn element in paint order, a parent before its
//! children, each with its rectangle in the preview's own logical pixels.
//! The element under a point is the last one painted that holds it: the
//! topmost.

use byard_core::inspect::{ElementKey, FrameRecord, NO_FILE, ROOT, RecordedElement};

/// Whether `rect` (`[x, y, width, height]`) holds `point`.
fn holds(rect: [f32; 4], point: (f32, f32)) -> bool {
    let [x, y, w, h] = rect;
    point.0 >= x && point.0 < x + w && point.1 >= y && point.1 < y + h
}

/// The topmost element of `record` at `point` that is written somewhere: an
/// element the engine made with no span (none is) cannot be selected.
#[must_use]
pub fn element_at(record: &FrameRecord, point: (f32, f32)) -> Option<&RecordedElement> {
    record
        .elements
        .iter()
        .rev()
        .find(|e| e.span.file != NO_FILE && holds(e.rect, point))
}

/// The element of `record` with `key`; the first painted when two share it.
#[must_use]
pub fn by_key(record: &FrameRecord, key: ElementKey) -> Option<&RecordedElement> {
    record.elements.iter().find(|e| e.key == key)
}

/// The element that encloses `element`, if it is not at the root.
#[must_use]
pub fn parent_of<'r>(
    record: &'r FrameRecord,
    element: &RecordedElement,
) -> Option<&'r RecordedElement> {
    if element.parent == ROOT {
        return None;
    }
    record.elements.iter().find(|e| e.uid == element.parent)
}

/// The elements `element` encloses directly, in paint order.
pub fn children_of<'r>(
    record: &'r FrameRecord,
    element: &'r RecordedElement,
) -> impl Iterator<Item = &'r RecordedElement> {
    record
        .elements
        .iter()
        .filter(move |e| e.parent == element.uid)
}

/// What `element` is: `Column`, `Text`, a native view's name.
#[must_use]
pub fn kind_of<'r>(record: &'r FrameRecord, element: &RecordedElement) -> &'r str {
    record
        .dictionary
        .as_deref()
        .and_then(|d| d.name(element.kind))
        .unwrap_or("")
}

/// The display path of the file `element` is written in (`src/parts.byd`),
/// and whether that file is the project's own.
#[must_use]
pub fn file_of<'r>(record: &'r FrameRecord, element: &RecordedElement) -> Option<(&'r str, bool)> {
    let dictionary = record.dictionary.as_deref()?;
    let file = dictionary
        .files
        .get(usize::try_from(element.span.file).ok()?)?;
    Some((
        file.path.as_str(),
        file.origin == byard_core::inspect::SourceOrigin::Project,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use byard_core::inspect::{Dictionary, FileSpan, SourceFile, SourceOrigin, TextRef};

    use super::*;

    fn element(uid: u32, parent: u32, rect: [f32; 4]) -> RecordedElement {
        RecordedElement {
            key: ElementKey(u64::from(uid) * 10),
            uid,
            parent,
            inst: 0,
            kind: 0,
            span: FileSpan {
                file: 0,
                start: uid,
                end: uid + 1,
            },
            rect,
            text: TextRef::default(),
            row: None,
        }
    }

    fn record() -> FrameRecord {
        FrameRecord {
            frame: 1,
            viewport: [0.0, 0.0],
            elements: vec![
                element(1, ROOT, [0.0, 0.0, 100.0, 100.0]),
                element(2, 1, [10.0, 10.0, 40.0, 20.0]),
                element(3, 1, [10.0, 40.0, 40.0, 20.0]),
                element(4, 3, [12.0, 42.0, 10.0, 10.0]),
            ],
            text: String::new(),
            dictionary: Some(Arc::new(Dictionary {
                generation: 1,
                files: vec![SourceFile {
                    path: "src/parts.byd".to_string(),
                    origin: SourceOrigin::Project,
                }],
                names: vec!["Column".to_string()],
                instances: Vec::new(),
            })),
        }
    }

    #[test]
    fn the_topmost_element_under_a_point_is_picked() {
        let record = record();
        assert_eq!(element_at(&record, (15.0, 45.0)).map(|e| e.uid), Some(4));
        assert_eq!(element_at(&record, (40.0, 45.0)).map(|e| e.uid), Some(3));
        assert_eq!(element_at(&record, (90.0, 90.0)).map(|e| e.uid), Some(1));
        assert_eq!(element_at(&record, (100.0, 50.0)), None);
    }

    #[test]
    fn an_element_is_found_by_key_with_its_family() {
        let record = record();
        let three = by_key(&record, ElementKey(30)).map(|e| e.uid);
        assert_eq!(three, Some(3));
        let four = by_key(&record, ElementKey(40)).copied().unwrap();
        assert_eq!(parent_of(&record, &four).map(|e| e.uid), Some(3));
        let one = by_key(&record, ElementKey(10)).copied().unwrap();
        assert_eq!(parent_of(&record, &one), None);
        let kids: Vec<u32> = children_of(&record, &one).map(|e| e.uid).collect();
        assert_eq!(kids, [2, 3]);
        assert_eq!(kind_of(&record, &one), "Column");
        assert_eq!(file_of(&record, &one), Some(("src/parts.byd", true)));
    }
}
