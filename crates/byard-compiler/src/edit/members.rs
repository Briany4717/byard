//! Putting a member into the space between two others, and taking one out,
//! so that putting it back where it was gives back the same lines.
//!
//! A block's text is its items (members, an element's `on <state>` blocks)
//! with the space between them. Where the items around a place are on lines
//! of their own, that space is whole lines: blank ones and comments that
//! belong to no item. A member taken out of such a place takes its lines and,
//! where two blank lines would meet (or one would follow a `{` or come before
//! a `}`), one blank line with it; [`Placement::Lines`] records which, and how
//! many of the space's lines were above it, so the inverse puts it back
//! between the same lines. Where the items share a line, the member goes on
//! that line.

use super::blocks::Slot;
use super::change::Placement;
use super::layout::{Extent, Lines, starts_with_comment};
use crate::fmt::{Edit, INDENT};

/// Where the place lies: whether what is before and what is after it are on
/// different lines, and how many whole lines are between them.
fn gap(lines: &Lines, slot: Slot) -> Option<usize> {
    let (prev, next) = (lines.line_of(slot.prev_end), lines.line_of(slot.next_start));
    (prev < next).then(|| next - prev - 1)
}

/// Whether the place is last in a block whose other items, if any, share the
/// line of its `{`, so that a member on lines of its own there puts the `}`
/// on a line of its own too: `{ A\n    M\n}` and `{\n    M\n}`, the way the
/// formatter breaks `{ A M }` and `{ M }` when they are too long.
fn breaks_closer(lines: &Lines, slot: Slot) -> bool {
    slot.closer && lines.line_of(slot.prev_end) == lines.line_of(slot.inner_start)
}

/// An edit that puts a member in, and where the member's own text starts in
/// what it writes.
#[derive(Debug)]
pub(super) struct Placed {
    pub edit: Edit,
    pub source_at: usize,
}

/// The placement `placement` stands for at `slot`, for `source`:
/// [`Placement::Auto`] made one of the others.
///
/// Where the neighbours are on lines of their own, below the last blank line
/// of the space between them, so that no comment that belongs to no member
/// comes to sit right above it and travel with it from then on. Where they
/// share a line, on that line, unless it is the last place of a block on
/// the line of its `{` and `source` has a comment or more than one line:
/// then on lines of its own, the `}` on the next.
pub(super) fn resolve(
    text: &str,
    lines: &Lines,
    slot: Slot,
    source: &str,
    placement: Placement,
) -> Option<Placement> {
    Some(match (placement, gap(lines, slot)) {
        (Placement::Auto, Some(len)) => {
            let prev = lines.line_of(slot.prev_end);
            let above = (1..=len)
                .rev()
                .find(|&p| lines.is_blank(text, prev + p))
                .unwrap_or(0);
            Placement::Lines {
                gap_lines_above: u32::try_from(above).ok()?,
                blank_before: false,
                blank_after: false,
            }
        }
        (Placement::Auto, None)
            if breaks_closer(lines, slot)
                && (starts_with_comment(source) || source.contains('\n')) =>
        {
            Placement::Lines {
                gap_lines_above: 0,
                blank_before: false,
                blank_after: false,
            }
        }
        (Placement::Auto, None) => Placement::AfterPrevious,
        (chosen, _) => chosen,
    })
}

/// Whether `placement` at `slot` puts `source` on lines of its own.
pub(super) fn on_own_lines(
    text: &str,
    lines: &Lines,
    slot: Slot,
    source: &str,
    placement: Placement,
) -> bool {
    matches!(
        resolve(text, lines, slot, source, placement),
        Some(Placement::Lines { .. })
    )
}

/// The edit that puts `source` (one member, which ends with a comment when
/// `ends_in_comment`) at `slot` of `text`, its first line indented by
/// `indent` columns when it goes on lines of its own. `None` when
/// `placement` cannot be made there.
pub(super) fn insert(
    text: &str,
    lines: &Lines,
    slot: Slot,
    source: &str,
    ends_in_comment: bool,
    placement: Placement,
    indent: usize,
) -> Option<Placed> {
    let gap = gap(lines, slot);
    let placement = resolve(text, lines, slot, source, placement)?;
    match placement {
        Placement::AfterPrevious => {
            // A comment ends the line before: nothing can follow it there.
            if slot.prev_comment {
                return None;
            }
            // This one's comment would swallow what follows on the line, so
            // that goes to the next.
            let end = if ends_in_comment && gap.is_none() {
                "\n"
            } else if slot.opener && slot.closer && slot.prev_end == slot.next_start {
                // Into `{}`: one space on each side, `{ member }`.
                " "
            } else {
                ""
            };
            // Its own comments start a line, or they would belong to the
            // member before.
            let lead = if starts_with_comment(source) {
                "\n"
            } else {
                " "
            };
            Some(Placed {
                edit: at(slot.prev_end, format!("{lead}{source}{end}")),
                source_at: lead.len(),
            })
        }
        Placement::BeforeNext => {
            if ends_in_comment {
                return None;
            }
            Some(Placed {
                edit: at(slot.next_start, format!("{source} ")),
                source_at: 0,
            })
        }
        Placement::Lines {
            gap_lines_above,
            blank_before,
            blank_after,
        } => {
            if gap.is_none()
                && breaks_closer(lines, slot)
                && gap_lines_above == 0
                && !blank_before
                && !blank_after
            {
                let closer_indent = indent.saturating_sub(INDENT);
                let mut new = String::with_capacity(source.len() + indent + closer_indent + 2);
                new.push('\n');
                new.extend(std::iter::repeat_n(' ', indent));
                let source_at = new.len();
                new.push_str(source);
                new.push('\n');
                new.extend(std::iter::repeat_n(' ', closer_indent));
                return Some(Placed {
                    edit: Edit {
                        start: slot.prev_end,
                        end: slot.next_start,
                        text: new,
                    },
                    source_at,
                });
            }
            let len = gap?;
            let above = gap_lines_above as usize;
            if above > len {
                return None;
            }
            let line = lines.line_of(slot.prev_end) + 1 + above;
            let mut new = String::with_capacity(source.len() + indent + 3);
            if blank_before {
                new.push('\n');
            }
            new.extend(std::iter::repeat_n(' ', indent));
            let source_at = new.len();
            new.push_str(source);
            new.push('\n');
            if blank_after {
                new.push('\n');
            }
            Some(Placed {
                edit: at(lines.start(line), new),
                source_at,
            })
        }
        Placement::Auto => None,
    }
}

/// The edit that takes the member whose extent is `member` out of `slot`, and
/// the placement that puts it back.
pub(super) fn remove(text: &str, lines: &Lines, slot: Slot, member: Extent) -> (Edit, Placement) {
    let first = lines.line_of(member.start);
    let last = lines.line_of(member.end);
    let prev = lines.line_of(slot.prev_end);
    let next = lines.line_of(slot.next_start);
    let own_start = prev < first;
    let own_end = last < next;
    if own_start && own_end {
        let above = first - prev - 1;
        let below = next - last - 1;
        if breaks_closer(lines, slot) && above == 0 && below == 0 {
            // `{ A\n    M\n}` and `{\n    M\n}`: the `}` goes back on the
            // line of the `{`, as `{ A }` and `{}`.
            let space = if slot.opener { "" } else { " " };
            return (
                Edit {
                    start: slot.prev_end,
                    end: slot.next_start,
                    text: space.to_string(),
                },
                Placement::Lines {
                    gap_lines_above: 0,
                    blank_before: false,
                    blank_after: false,
                },
            );
        }
        let blank_above = above > 0 && lines.is_blank(text, first - 1);
        let blank_below = below > 0 && lines.is_blank(text, last + 1);
        // What the lines around become once the member's are gone: no blank
        // line right after the `{`, none right before the `}`, never two.
        let (drop_above, drop_below) =
            if slot.opener && above == 0 && blank_below || blank_above && blank_below {
                (false, true)
            } else if slot.closer && below == 0 && blank_above {
                (true, false)
            } else {
                (false, false)
            };
        let from = lines.start(first - usize::from(drop_above));
        let to = lines.start(last + 1 + usize::from(drop_below));
        let kept_above = above - usize::from(drop_above);
        return (
            Edit {
                start: from,
                end: to,
                text: String::new(),
            },
            Placement::Lines {
                // Spans are `u32`, so no gap has more lines than that holds.
                gap_lines_above: u32::try_from(kept_above).unwrap_or(u32::MAX),
                blank_before: drop_above,
                blank_after: drop_below,
            },
        );
    }
    if slot.opener && slot.closer && !own_start && !own_end {
        // Alone between `{` and `}` on one line: the block is left `{}`.
        return (
            Edit {
                start: slot.prev_end,
                end: slot.next_start,
                text: String::new(),
            },
            Placement::AfterPrevious,
        );
    }
    if own_start {
        // First on its line, with the next item after it on the same line.
        return (
            Edit {
                start: member.start,
                end: slot.next_start,
                text: String::new(),
            },
            Placement::BeforeNext,
        );
    }
    // A comment at its end put what follows on the next line, one column in, as
    // `insert` writes it: that comes back to this line.
    let joined = text[member.end..slot.next_start]
        .strip_suffix(' ')
        .filter(|&end| member.end > member.token_end && (end == "\n" || end == "\r\n"));
    (
        Edit {
            start: slot.prev_end,
            end: member.end + joined.map_or(0, str::len),
            text: String::new(),
        },
        Placement::AfterPrevious,
    )
}

fn at(offset: usize, text: String) -> Edit {
    Edit {
        start: offset,
        end: offset,
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block's text, its members' extents (by their text), and the slot
    /// around member `i` or before it.
    struct Case {
        text: String,
        lines: Lines,
        items: Vec<Extent>,
        inner_start: usize,
        close: usize,
    }

    impl Case {
        fn new(text: &str, items: &[&str]) -> Self {
            let mut from = 0;
            let items = items
                .iter()
                .map(|item| {
                    let start = text[from..].find(item).unwrap() + from;
                    from = start + item.len();
                    Extent {
                        start,
                        end: from,
                        token_end: start + item.find(" //").unwrap_or(item.len()),
                    }
                })
                .collect();
            Self {
                text: text.to_string(),
                lines: Lines::new(text),
                items,
                inner_start: text.find('{').unwrap() + 1,
                close: text.rfind('}').unwrap(),
            }
        }

        fn slot(&self, prev: Option<usize>, next: Option<usize>) -> Slot {
            Slot {
                inner_start: self.inner_start,
                prev_end: prev.map_or(self.inner_start, |p| self.items[p].end),
                prev_comment: false,
                opener: prev.is_none(),
                next_start: next.map_or(self.close, |n| self.items[n].start),
                closer: next.is_none(),
            }
        }

        /// Removes item `i` and puts it back; both texts.
        fn round_trip(&self, i: usize) -> (String, String) {
            let prev = i.checked_sub(1);
            let next = (i + 1 < self.items.len()).then_some(i + 1);
            let member = self.items[i];
            let (edit, placement) = remove(&self.text, &self.lines, self.slot(prev, next), member);
            let removed = apply(&self.text, &edit);
            let source = &self.text[member.start..member.end];
            // The neighbours, in the text with the member gone.
            let gone = edit.end - edit.start;
            let shift = |at: usize| if at >= edit.end { at - gone } else { at };
            let lines = Lines::new(&removed);
            let slot = Slot {
                inner_start: self.inner_start,
                prev_end: prev.map_or(self.inner_start, |p| shift(self.items[p].end)),
                prev_comment: false,
                opener: prev.is_none(),
                next_start: next.map_or(shift(self.close), |n| shift(self.items[n].start)),
                closer: next.is_none(),
            };
            let commented = member.end > member.token_end;
            let back = insert(&removed, &lines, slot, source, commented, placement, 0)
                .unwrap()
                .edit;
            (removed.clone(), apply(&removed, &back))
        }
    }

    fn unindented(text: &str) -> String {
        text.split('\n')
            .map(str::trim_start)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn apply(text: &str, edit: &Edit) -> String {
        format!("{}{}{}", &text[..edit.start], edit.text, &text[edit.end..])
    }

    /// Every member of these blocks, taken out and put back, gives back the
    /// same text, blank lines and loose comments where they were.
    #[test]
    fn a_member_taken_out_and_put_back_gives_back_the_text() {
        let cases = [
            ("{\n    A\n    M\n    B\n}", vec!["A", "M", "B"]),
            ("{\n    A\n\n    M\n    B\n}", vec!["A", "M", "B"]),
            ("{\n    A\n    M\n\n    B\n}", vec!["A", "M", "B"]),
            ("{\n    A\n\n    M\n\n    B\n}", vec!["A", "M", "B"]),
            ("{\n    M\n\n    B\n}", vec!["M", "B"]),
            ("{\n    A\n\n    M\n}", vec!["A", "M"]),
            ("{\n    // loose\n\n    M\n    B\n}", vec!["M", "B"]),
            (
                "{\n    A\n\n    // loose\n\n    M\n\n    // other\n\n    B\n}",
                vec!["A", "M", "B"],
            ),
            ("{ A M B }", vec!["A", "M", "B"]),
            ("{ M }", vec!["M"]),
            ("{\n    M\n}", vec!["M"]),
            ("{\n    A M\n    B\n}", vec!["A", "M", "B"]),
            ("{\n    A\n    M B\n}", vec!["A", "M", "B"]),
            ("{ A\n    M\n}", vec!["A", "M"]),
            ("{ A B\n    M\n}", vec!["A", "B", "M"]),
            ("{ M // c\n B }", vec!["M // c", "B"]),
            ("{ A M\n B }", vec!["A", "M", "B"]),
        ];
        for (text, items) in cases {
            let case = Case::new(text, &items);
            for i in 0..items.len() {
                let (removed, back) = case.round_trip(i);
                // The formatter indents the lines afterwards.
                assert_eq!(
                    unindented(&back),
                    unindented(text),
                    "item {i} of {text:?}, removed: {removed:?}"
                );
                assert!(!removed.contains("\n\n\n"), "{removed:?}");
                assert!(!removed.contains("{\n\n"), "{removed:?}");
            }
        }
    }

    #[test]
    fn auto_goes_right_above_the_next_member_or_on_the_shared_line() {
        let case = Case::new(
            "{\n    A\n\n    // loose\n    B\n}",
            &["A", "// loose\n    B"],
        );
        let edit = insert(
            &case.text,
            &case.lines,
            case.slot(Some(0), Some(1)),
            "N",
            false,
            Placement::Auto,
            0,
        )
        .unwrap()
        .edit;
        assert_eq!(
            apply(&case.text, &edit),
            "{\n    A\n\nN\n    // loose\n    B\n}"
        );
        let case = Case::new("{ A B }", &["A", "B"]);
        let edit = insert(
            &case.text,
            &case.lines,
            case.slot(Some(0), Some(1)),
            "N",
            false,
            Placement::Auto,
            0,
        )
        .unwrap()
        .edit;
        assert_eq!(apply(&case.text, &edit), "{ A N B }");
        // A member that ends with a comment ends the shared line.
        let edit = insert(
            &case.text,
            &case.lines,
            case.slot(Some(0), Some(1)),
            "N // c",
            true,
            Placement::Auto,
            0,
        )
        .unwrap()
        .edit;
        assert_eq!(apply(&case.text, &edit), "{ A N // c\n B }");
        // Below a comment that belongs to no member, not right under it.
        let case = Case::new("{\n    A\n    // tail\n}", &["A"]);
        let edit = insert(
            &case.text,
            &case.lines,
            case.slot(Some(0), None),
            "N",
            false,
            Placement::Auto,
            0,
        )
        .unwrap()
        .edit;
        assert_eq!(apply(&case.text, &edit), "{\n    A\nN\n    // tail\n}");
    }
}
