//! What does not fit where a preview draws it: text cut by its box, and
//! elements that reach past their parent or the preview. Worked out from
//! each frame a cell draws, so every variant of a preview, a narrow phone
//! or a large text, has its own marks.

use std::collections::HashMap;

use byard_core::frame::{RenderFrame, TextLine};
use byard_core::inspect::{FrameRecord, ROOT, RecordedElement};

use crate::words::{self, Arg, Language};

/// Room for rounding. Layout puts both edges of a box on whole pixels, and each
/// may move by half of one, so a box is up to a pixel less than what it holds.
const SLACK: f32 = 1.0;

/// Containers whose children reach past them by design: a scroll view's
/// content is as long as it is, and an overlay is placed against its anchor.
const REACH_PAST: [&str; 3] = ["ScrollView", "Overlay", "ZStack"];

/// One thing a preview does not fit.
#[derive(Debug, Clone, Default, PartialEq, byard::IntoHostValue)]
pub struct Overflow {
    /// The box marked, in the preview's logical pixels: the cut text's own,
    /// or the part of an element past its parent.
    pub x: f64,
    /// The box's top edge.
    pub y: f64,
    /// Its width.
    pub w: f64,
    /// Its height.
    pub h: f64,
    /// `text` for text cut by its box or running past its parent, `box` for
    /// any other element past its parent.
    pub what: String,
    /// What it is, for the person: `Text cut: needs 212 × 18, has 120 × 18`.
    pub note: String,
}

/// What `record`'s frame, `frame`, drawn at `size`, does not fit.
/// `measure` gives the size a line takes, wrapped within a width or on one
/// line, as layout measured it.
pub fn find(
    record: &FrameRecord,
    frame: &RenderFrame,
    size: (f32, f32),
    measure: impl FnMut(&TextLine, Option<f32>) -> (f32, f32),
) -> Vec<Overflow> {
    find_in(Language::En, record, frame, size, measure)
}

/// [`find`] with notes written in `lang`.
pub fn find_in(
    lang: Language,
    record: &FrameRecord,
    frame: &RenderFrame,
    size: (f32, f32),
    mut measure: impl FnMut(&TextLine, Option<f32>) -> (f32, f32),
) -> Vec<Overflow> {
    let Some(dictionary) = record.dictionary.as_deref() else {
        return Vec::new();
    };
    let kind_of = |e: &RecordedElement| dictionary.name(e.kind).unwrap_or("");
    let mut out = Vec::new();
    for line in frame.texts() {
        if line.text.is_empty() {
            continue;
        }
        let Some(element) = text_element(record, line, &kind_of) else {
            continue;
        };
        let [x, y, w, h] = element.rect;
        let (natural_w, natural_h) = measure(line, None);
        let (_, wrapped_h) = measure(line, Some(w));
        // It wraps and still does not fit, or it is taller than its box: the
        // box cuts it, on its side or at its foot.
        let cut = (natural_w > w + SLACK && wrapped_h > h + SLACK) || natural_h > h + SLACK;
        if cut {
            let nat_w = format!("{}", natural_w.ceil());
            let box_w = format!("{}", w.round());
            let box_h = format!("{}", h.round());
            out.push(Overflow {
                x: f64::from(x),
                y: f64::from(y),
                w: f64::from(w),
                h: f64::from(h),
                what: "text".to_owned(),
                note: words::say(
                    lang,
                    "Text cut: {width} px wide on one line, in a box of {box_w} \u{d7} {box_h}",
                    &[
                        ("width", Arg::from(nat_w.as_str())),
                        ("box_w", Arg::from(box_w.as_str())),
                        ("box_h", Arg::from(box_h.as_str())),
                    ],
                ),
            });
        }
    }
    let at: HashMap<u32, &RecordedElement> = record.elements.iter().map(|e| (e.uid, e)).collect();
    for element in &record.elements {
        let [x, y, w, h] = element.rect;
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let (bounds, around) = if element.parent == ROOT {
            ([0.0, 0.0, size.0, size.1], words::tr(lang, "the preview"))
        } else {
            let Some(parent) = at.get(&element.parent) else {
                continue;
            };
            let kind = kind_of(parent);
            if REACH_PAST.contains(&kind) {
                continue;
            }
            (parent.rect, kind)
        };
        let [bx, by, bw, bh] = bounds;
        let (left, top) = (x.max(bx), y.max(by));
        let (right, bottom) = ((x + w).min(bx + bw), (y + h).min(by + bh));
        let past = [bx - x, by - y, (x + w) - (bx + bw), (y + h) - (by + bh)];
        let most = past.iter().copied().fold(0.0_f32, f32::max);
        if most <= SLACK {
            continue;
        }
        // The part outside: the element less what its bounds hold of it.
        let outside = if past[2] > SLACK {
            [right, y, x + w - right, h]
        } else if past[3] > SLACK {
            [x, bottom, w, y + h - bottom]
        } else if past[0] > SLACK {
            [x, y, left - x, h]
        } else {
            [x, y, w, top - y]
        };
        let kind = kind_of(element);
        // A line that does not wrap is as wide as its text, and runs past
        // the box that holds it.
        let text = kind == "Text";
        let px = format!("{}", most.ceil());
        let pattern = if text {
            "{kind} runs {px} px past {around}"
        } else {
            "{kind} reaches {px} px past {around}"
        };
        out.push(Overflow {
            x: f64::from(outside[0]),
            y: f64::from(outside[1]),
            w: f64::from(outside[2]),
            h: f64::from(outside[3]),
            what: if text { "text" } else { "box" }.to_owned(),
            note: words::say(
                lang,
                pattern,
                &[
                    ("kind", Arg::from(kind)),
                    ("px", Arg::from(px.as_str())),
                    ("around", Arg::from(around)),
                ],
            ),
        });
    }
    out
}

/// The `Text` element `line` draws: the innermost one with its text whose
/// box holds where the line starts.
fn text_element<'r>(
    record: &'r FrameRecord,
    line: &TextLine,
    kind_of: &impl Fn(&RecordedElement) -> &'r str,
) -> Option<&'r RecordedElement> {
    // The line's baseline is inside its box, a little above its foot.
    let (px, py) = (line.x + 0.5, line.y - line.font_size * 0.25);
    record.elements.iter().rev().find(|e| {
        let [x, y, w, h] = e.rect;
        kind_of(e) == "Text"
            && record.text_of(e) == line.text
            && px >= x - SLACK
            && px <= x + w + SLACK
            && py >= y - line.font_size
            && py <= y + h + line.font_size
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use byard_core::inspect::{Dictionary, FileSpan, SourceFile, SourceOrigin, TextRef};

    use super::*;

    fn element(uid: u32, parent: u32, kind: u16, rect: [f32; 4], text: TextRef) -> RecordedElement {
        RecordedElement {
            key: byard_core::inspect::ElementKey(u64::from(uid)),
            uid,
            parent,
            inst: 0,
            kind,
            span: FileSpan::default(),
            rect,
            text,
            row: None,
        }
    }

    fn record(elements: Vec<RecordedElement>, text: &str) -> FrameRecord {
        FrameRecord {
            frame: 1,
            viewport: [0.0, 0.0],
            elements,
            text: text.to_string(),
            dictionary: Some(Arc::new(Dictionary {
                generation: 1,
                files: vec![SourceFile {
                    path: "src/main.byd".to_string(),
                    origin: SourceOrigin::Project,
                }],
                names: vec!["Column".to_string(), "Text".to_string()],
                instances: Vec::new(),
            })),
        }
    }

    #[test]
    fn a_child_past_its_parent_is_marked_by_the_part_outside() {
        let r = record(
            vec![
                element(1, ROOT, 0, [0.0, 0.0, 100.0, 50.0], TextRef::default()),
                element(2, 1, 0, [10.0, 10.0, 120.0, 20.0], TextRef::default()),
                element(3, 1, 0, [10.0, 30.0, 80.0, 20.0], TextRef::default()),
            ],
            "",
        );
        let found = find(&r, &RenderFrame::new(), (100.0, 50.0), |_, _| (0.0, 0.0));
        assert_eq!(found.len(), 1, "{found:#?}");
        let o = &found[0];
        assert_eq!((o.x, o.y, o.w, o.h), (100.0, 10.0, 30.0, 20.0));
        assert_eq!(o.what, "box");
        assert_eq!(o.note, "Column reaches 30 px past Column");
    }

    #[test]
    fn an_element_past_the_preview_is_marked() {
        let r = record(
            vec![element(
                1,
                ROOT,
                0,
                [0.0, 0.0, 100.0, 80.0],
                TextRef::default(),
            )],
            "",
        );
        let found = find(&r, &RenderFrame::new(), (100.0, 50.0), |_, _| (0.0, 0.0));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].note, "Column reaches 30 px past the preview");
        assert_eq!((found[0].y, found[0].h), (50.0, 30.0));
    }
}
