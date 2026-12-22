//! The texts an edit goes through, and turning the changes made on each into
//! changes on the source, as few and as small as they can be.
//!
//! An edit is made in stages: a move takes a member out, then puts it in the
//! text that is left; the formatter then lays out the text the caller wrote.
//! A caller wants none of that, only the bytes of its own text that change.

use std::ops::Range;

use crate::fmt::Edit;

/// The source, and each stage made on it: its changes, on the text before it,
/// and the text after it.
pub(super) struct Stages<'s> {
    source: &'s str,
    done: Vec<(Vec<Edit>, String)>,
    /// Ranges of the current text that the stages wrote or joined, which the
    /// formatter must look at.
    touched: Vec<Range<usize>>,
}

impl<'s> Stages<'s> {
    pub(super) fn new(source: &'s str) -> Self {
        Self {
            source,
            done: Vec::new(),
            touched: Vec::new(),
        }
    }

    /// The text after the last stage.
    pub(super) fn text(&self) -> &str {
        self.done.last().map_or(self.source, |(_, text)| text)
    }

    /// Makes `edits` (in order, none overlapping) on the current text, as a
    /// new stage whose result needs no formatting of its own: taking whole
    /// lines or a member out of a line leaves the rest as it was laid out.
    /// (Formatting there could even lose what the author wrote: the
    /// formatter takes out blank lines between a `{` and its first token,
    /// comments or not.) The ranges touched so far follow the edits.
    /// A line written into a file with `\r\n` line ends gets one too.
    pub(super) fn push_quiet(&mut self, mut edits: Vec<Edit>) {
        if crate::fmt::is_crlf(self.source) {
            for edit in &mut edits {
                with_crlf(&mut edit.text);
            }
        }
        for range in &mut self.touched {
            *range = map(range.start, &edits, false)..map(range.end, &edits, true);
        }
        let text = splice(self.text(), &edits);
        self.done.push((edits, text));
    }

    /// Has the formatter look at `range` of the current text too.
    pub(super) fn touch(&mut self, range: Range<usize>) {
        self.touched.push(range);
    }

    /// Has the formatter look at the text between the tokens of `range` of
    /// the current text, and not at the space around them: that is laid out
    /// by the edit, and the lines around keep theirs.
    pub(super) fn touch_inside(&mut self, range: Range<usize>) {
        let text = self.text();
        let Some(inside) = text.get(range.clone()) else {
            return;
        };
        let start = range.start + (inside.len() - inside.trim_start().len());
        let end = range.start + inside.trim_end().len();
        // The formatter takes the space right before a range's first byte
        // and right after its last as part of it; one byte in from each end,
        // that space is left out and every space between two tokens inside
        // is still met.
        if end > start + 1 {
            self.touched.push(start + 1..end - 1);
        }
    }

    /// Makes `edits` as a new stage, and has the formatter look at the text
    /// between the tokens of what `range` (of the text before them) becomes.
    pub(super) fn push_inside(&mut self, edits: Vec<Edit>, range: Range<usize>) {
        let range = map(range.start, &edits, false)..map(range.end, &edits, true);
        self.push_quiet(edits);
        self.touch_inside(range);
    }

    /// The ranges of the current text the stages touched.
    pub(super) fn touched(&self) -> &[Range<usize>] {
        &self.touched
    }

    /// The text the stages started from.
    pub(super) fn source(&self) -> &'s str {
        self.source
    }

    /// The changes on the source that give the current text with `last`
    /// (changes on the current text, in order, none overlapping) made: one
    /// for each place that changed, each trimmed to the bytes that differ.
    pub(super) fn compose(&self, last: &[Edit]) -> Vec<Edit> {
        let mut composed: Vec<Edit> = Vec::new();
        let mut input = self.source;
        for (edits, output) in &self.done {
            composed = compose_one(&composed, input, edits);
            input = output;
        }
        composed = compose_one(&composed, input, last);
        composed
            .into_iter()
            .filter_map(|edit| trim(self.source, edit))
            .collect()
    }
}

/// Gives every line end of `text` that is a bare `\n` the `\r` of a CRLF.
fn with_crlf(text: &mut String) {
    let mut from = 0;
    while let Some(at) = text[from..].find('\n').map(|i| from + i) {
        if text[..at].ends_with('\r') {
            from = at + 1;
        } else {
            text.insert(at, '\r');
            from = at + 2;
        }
    }
}

/// Whether `text` with `edits` made is `expected`, compared piece by piece
/// without building it.
pub(super) fn gives(text: &str, edits: &[Edit], expected: &str) -> bool {
    let mut rest = expected;
    let mut at = 0;
    // Takes `piece` off the front of what is left of `expected`.
    let mut take = |piece: Option<&str>| {
        let Some(after) = piece.and_then(|p| rest.strip_prefix(p)) else {
            return false;
        };
        rest = after;
        true
    };
    for edit in edits {
        if edit.start < at || !take(text.get(at..edit.start)) || !take(Some(&edit.text)) {
            return false;
        }
        at = edit.end;
    }
    take(text.get(at..)) && rest.is_empty()
}

/// `text` with `edits`, in order and none overlapping, made. An edit that is
/// not (a range past the end, or through a character) loses the text it
/// covers; what is made is parsed or compared afterwards, which finds that.
pub(super) fn splice(text: &str, edits: &[Edit]) -> String {
    let grown: usize = edits.iter().map(|e| e.text.len()).sum();
    let mut out = String::with_capacity(text.len() + grown);
    let mut at = 0;
    for edit in edits {
        out.push_str(text.get(at..edit.start).unwrap_or_default());
        out.push_str(&edit.text);
        at = edit.end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    out
}

/// Where `at` of a text is once `edits` are made on it. A place inside a
/// replaced range, or at an insertion, goes to the start of what replaces it
/// (`right` false, for the start of a range) or to its end (`right` true, for
/// the end of one), so a range only ever grows.
fn map(at: usize, edits: &[Edit], right: bool) -> usize {
    let (mut old_end, mut new_end) = (0, 0);
    for edit in edits {
        let new_start = new_end + (edit.start - old_end);
        let before = if right {
            at < edit.start
        } else {
            at <= edit.start
        };
        if before {
            return new_start - (edit.start - at);
        }
        if at < edit.end || (right && at == edit.end) {
            return if right {
                new_start + edit.text.len()
            } else {
                new_start
            };
        }
        old_end = edit.end;
        new_end = new_start + edit.text.len();
    }
    new_end + (at - old_end)
}

/// One range of a stage's input and where it came from.
struct Span {
    /// The range, in the stage's input.
    range: Range<usize>,
    /// For a change made before: its range in the source. For one of this
    /// stage's: `None`.
    source: Option<Range<usize>>,
    /// For one of this stage's changes: its index.
    edit: usize,
}

/// `composed` (changes on the source that give `input`) followed by `edits`
/// (changes on `input`), as changes on the source. Changes that overlap or
/// touch in `input` become one. The changes are this module's, in order and
/// on character boundaries; [`gives`] checks the result all the same.
fn compose_one(composed: &[Edit], input: &str, edits: &[Edit]) -> Vec<Edit> {
    if edits.is_empty() {
        return composed.to_vec();
    }
    let mut spans = Vec::with_capacity(composed.len() + edits.len());
    let mut shift_old = 0;
    let mut shift_new = 0;
    for c in composed {
        let start = shift_new + (c.start - shift_old);
        let end = start + c.text.len();
        spans.push(Span {
            range: start..end,
            source: Some(c.start..c.end),
            edit: 0,
        });
        shift_old = c.end;
        shift_new = end;
    }
    spans.extend(edits.iter().enumerate().map(|(i, e)| Span {
        range: e.start..e.end,
        source: None,
        edit: i,
    }));
    spans.sort_by_key(|s| (s.range.start, s.source.is_none()));

    // Where a place of `input` outside every earlier change is in the source.
    let to_source = |at: usize| -> usize {
        let (mut old_end, mut new_end) = (0, 0);
        for c in composed {
            let start = new_end + (c.start - old_end);
            if at <= start {
                break;
            }
            old_end = c.end;
            new_end = start + c.text.len();
        }
        old_end + (at - new_end)
    };

    let mut out = Vec::with_capacity(spans.len());
    let mut i = 0;
    while i < spans.len() {
        let mut j = i + 1;
        let mut hi = spans[i].range.end;
        while j < spans.len() && spans[j].range.start <= hi {
            hi = hi.max(spans[j].range.end);
            j += 1;
        }
        let group = &spans[i..j];
        if group.iter().all(|s| s.source.is_some()) {
            // Nothing of this stage here: the changes before stay as they were.
            out.extend(
                group
                    .iter()
                    .filter_map(|s| s.source.as_ref().zip(input.get(s.range.clone())))
                    .map(|(src, text)| Edit {
                        start: src.start,
                        end: src.end,
                        text: text.to_string(),
                    }),
            );
            i = j;
            continue;
        }
        let lo = group[0].range.start;
        let start = match &group[0].source {
            Some(src) => src.start,
            None => to_source(lo),
        };
        // The source end: the last earlier change's end, or the place after
        // the group mapped back.
        let last_composed = group.iter().rev().find_map(|s| {
            s.source
                .as_ref()
                .filter(|_| s.range.end == hi)
                .map(|src| src.end)
        });
        let end = last_composed.unwrap_or_else(|| to_source(hi));
        let mut text = String::new();
        let mut at = lo;
        for s in group.iter().filter(|s| s.source.is_none()) {
            if let Some(edit) = edits.get(s.edit) {
                text.push_str(input.get(at..edit.start).unwrap_or_default());
                text.push_str(&edit.text);
                at = edit.end;
            }
        }
        text.push_str(input.get(at..hi).unwrap_or_default());
        out.push(Edit { start, end, text });
        i = j;
    }
    out
}

/// `edit` without the bytes at its ends that the source already has there.
/// `None` when it changes nothing.
fn trim(source: &str, mut edit: Edit) -> Option<Edit> {
    let old = source.get(edit.start..edit.end)?;
    if old == edit.text {
        return None;
    }
    let mut prefix = old
        .bytes()
        .zip(edit.text.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(prefix) || !edit.text.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let (old, new) = (&old[prefix..], &edit.text[prefix..]);
    let mut suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    let text = new[..new.len() - suffix].to_string();
    edit.end -= suffix;
    edit.start += prefix;
    edit.text = text;
    Some(edit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: usize, end: usize, text: &str) -> Edit {
        Edit {
            start,
            end,
            text: text.to_string(),
        }
    }

    /// Composed changes made on the source give what the stages gave.
    fn check(source: &str, stages: &[Vec<Edit>], last: &[Edit]) -> Vec<Edit> {
        let mut s = Stages::new(source);
        for edits in stages {
            s.push_quiet(edits.clone());
        }
        let want = splice(s.text(), last);
        let composed = s.compose(last);
        assert_eq!(splice(source, &composed), want, "{composed:?}");
        composed
    }

    #[test]
    fn stages_compose_to_the_changes_on_the_source() {
        let src = "alpha beta gamma delta";
        // Take `beta ` out, then put it after `delta`: two places change.
        let edits = check(src, &[vec![at(6, 11, "")], vec![at(17, 17, " beta")]], &[]);
        assert_eq!(edits, vec![at(6, 11, ""), at(22, 22, " beta")]);
        // A later change over an earlier one is one change.
        let edits = check(src, &[vec![at(6, 10, "BETA")]], &[at(5, 11, "_B_")]);
        assert_eq!(edits, vec![at(5, 11, "_B_")]);
        // Changes that give back what was there are dropped.
        assert_eq!(
            check(src, &[vec![at(0, 5, "x")]], &[at(0, 1, "alpha")]),
            vec![]
        );
        // Several in one stage, and one that only touches an earlier one.
        check(
            src,
            &[vec![at(0, 0, "<"), at(5, 5, ">"), at(22, 22, "!")]],
            &[at(1, 1, "("), at(6, 6, ")"), at(24, 24, "?")],
        );
    }

    #[test]
    fn edits_are_compared_with_a_text_without_making_them() {
        let edits = [at(1, 2, "XY"), at(3, 3, "!")];
        assert!(gives("abcd", &edits, "aXYc!d"));
        assert!(!gives("abcd", &edits, "aXYc!"));
        assert!(!gives("abcd", &edits, "aXYcd"));
        assert!(!gives("abcd", &[at(2, 3, ""), at(1, 1, "")], "abd"));
        assert!(!gives("abcd", &[at(9, 9, "")], "abcd"));
    }

    #[test]
    fn a_change_is_trimmed_to_what_differs_on_character_boundaries() {
        assert_eq!(trim("aéb", at(0, 4, "aèb")), Some(at(1, 3, "è")));
        assert_eq!(trim("abc", at(0, 3, "abc")), None);
    }

    #[test]
    fn touched_ranges_follow_later_stages() {
        let mut s = Stages::new("0123456789");
        s.touch(8..9);
        s.push_inside(vec![at(2, 4, "ab cd")], 2..4);
        assert_eq!(s.touched(), &[11..12, 3..6]);
        s.push_quiet(vec![at(0, 1, "")]);
        assert_eq!(s.touched(), &[10..11, 2..5]);
    }

    /// The space around what is touched is left out; one character has
    /// nothing inside to format.
    #[test]
    fn inside_leaves_out_the_space_around() {
        let mut s = Stages::new("a  #[x: 1]  b");
        s.touch_inside(1..12);
        let inside = 4..9;
        assert_eq!(s.touched(), std::slice::from_ref(&inside));
        s.touch_inside(0..1);
        assert_eq!(s.touched(), std::slice::from_ref(&inside));
    }
}
