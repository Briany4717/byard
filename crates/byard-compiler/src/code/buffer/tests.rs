use byard_core::{KeyModifiers, MemoryClipboard};

use super::*;
use crate::code::Hang;

const LINUX: Keymap = Keymap { mac: false };
const MAC: Keymap = Keymap { mac: true };

fn none() -> KeyModifiers {
    KeyModifiers::default()
}

fn shift() -> KeyModifiers {
    KeyModifiers {
        shift: true,
        ..KeyModifiers::default()
    }
}

fn ctrl() -> KeyModifiers {
    KeyModifiers {
        ctrl: true,
        ..KeyModifiers::default()
    }
}

fn ctrl_shift() -> KeyModifiers {
    KeyModifiers {
        ctrl: true,
        shift: true,
        ..KeyModifiers::default()
    }
}

/// A buffer of `src` with the caret at the `|` in it (removed), indented
/// with four spaces, and a clipboard.
struct Ed {
    b: Buffer,
    clip: MemoryClipboard,
    now: u64,
}

impl Ed {
    fn new(src: &str) -> Self {
        let at = src.find('|').unwrap_or(0);
        let text = src.replacen('|', "", 1);
        let mut b = Buffer::new(&text, None);
        b.set_settings(Settings::default());
        let pos = b.text().pos_at(at);
        b.set_selection(Selection::caret(pos));
        Self {
            b,
            clip: MemoryClipboard::new(),
            now: 0,
        }
    }

    fn key(&mut self, key: &str, mods: KeyModifiers) -> Outcome {
        self.now += 10;
        self.b.key(key, mods, LINUX, &mut self.clip, self.now, 10)
    }

    fn mac(&mut self, key: &str, mods: KeyModifiers) -> Outcome {
        self.now += 10;
        self.b.key(key, mods, MAC, &mut self.clip, self.now, 10)
    }

    fn typ(&mut self, text: &str) {
        for c in text.chars() {
            self.now += 10;
            if c == '\n' {
                self.b.newline(self.now);
            } else {
                self.b.type_text(&c.to_string(), self.now);
            }
        }
    }

    /// The text with `|` at the caret, and `[`..`]` around a selection.
    fn show(&self) -> String {
        let text = self.b.to_text();
        let sel = self.b.selection();
        let head = self.b.text().offset(sel.head);
        if sel.is_empty() {
            let mut t = text;
            t.insert(head, '|');
            return t;
        }
        let (lo, hi) = sel.range();
        let (lo, hi) = (self.b.text().offset(lo), self.b.text().offset(hi));
        let mut t = text;
        t.insert(hi, ']');
        t.insert(lo, '[');
        t
    }
}

#[test]
fn typing_inserts_at_the_caret_and_replaces_a_selection() {
    let mut e = Ed::new("ab|cd");
    e.typ("xy");
    assert_eq!(e.show(), "abxy|cd");
    e.key("ArrowLeft", shift());
    e.key("ArrowLeft", shift());
    assert_eq!(e.show(), "ab[xy]cd");
    e.typ("Z");
    assert_eq!(e.show(), "abZ|cd");
}

#[test]
fn brackets_and_quotes_pair_and_are_stepped_over() {
    let mut e = Ed::new("|");
    e.typ("f(");
    assert_eq!(e.show(), "f(|)");
    e.typ("a)");
    assert_eq!(e.show(), "f(a)|");
    let mut e = Ed::new("x = |");
    e.typ("\"hi\"");
    assert_eq!(e.show(), "x = \"hi\"|");
    // Before a word, nothing pairs.
    let mut e = Ed::new("|abc");
    e.typ("(");
    assert_eq!(e.show(), "(|abc");
    // After a word, a quote does not pair: it closes or is an apostrophe.
    let mut e = Ed::new("don|");
    e.typ("'");
    assert_eq!(e.show(), "don'|");
    // Backspace between an empty pair deletes both.
    let mut e = Ed::new("[|]");
    e.key("Backspace", none());
    assert_eq!(e.show(), "|");
}

#[test]
fn a_bracket_typed_over_a_selection_wraps_it() {
    let mut e = Ed::new("say |hi");
    e.key("End", shift());
    e.typ("(");
    assert_eq!(e.show(), "say ([hi])");
    e.b.undo();
    assert_eq!(e.show(), "say [hi]");
}

#[test]
fn enter_keeps_the_indentation_and_opens_a_block() {
    let mut e = Ed::new("    let a = 1|");
    e.key("Enter", none());
    assert_eq!(e.show(), "    let a = 1\n    |");
    let mut e = Ed::new("View A() {|}");
    e.key("Enter", none());
    assert_eq!(e.show(), "View A() {\n    |\n}");
    let mut e = Ed::new("  Row {|");
    e.key("Enter", none());
    assert_eq!(e.show(), "  Row {\n      |");
    // Spaces around the break are not kept.
    let mut e = Ed::new("a   |  b");
    e.key("Enter", none());
    assert_eq!(e.show(), "a\n|b");
    // A closer typed on a blank line goes back to its block's indentation.
    let mut e = Ed::new("    Row {\n        |");
    e.typ("}");
    assert_eq!(e.show(), "    Row {\n    }|");
}

#[test]
fn tab_indents_to_the_next_stop_and_shift_tab_outdents() {
    let mut e = Ed::new("ab|");
    e.key("Tab", none());
    assert_eq!(e.show(), "ab  |");
    let mut e = Ed::new("|one\ntwo\nthree");
    e.key("ArrowDown", shift());
    e.key("ArrowDown", shift());
    // The third line is not taken: the selection ends at its start.
    e.key("Home", shift());
    assert_eq!(e.show(), "[one\ntwo\n]three");
    e.key("Tab", none());
    assert_eq!(e.show(), "[    one\n    two\n]three");
    e.key("Tab", shift());
    assert_eq!(e.show(), "[one\ntwo\n]three");
    let mut e = Ed::new("      x|");
    e.key("Tab", shift());
    assert_eq!(e.show(), "  x|");
    // A tab-indented file indents with tabs.
    let mut b = Buffer::new("a\n\tb\n\tc", None);
    assert_eq!(b.settings().indent, Indent::Tab);
    b.set_selection(Selection::caret(Pos::new(0, 0)));
    b.indent(0);
    assert_eq!(b.to_text(), "\ta\n\tb\n\tc");
}

#[test]
fn backspace_in_indentation_goes_to_the_previous_stop() {
    let mut e = Ed::new("      |x");
    e.key("Backspace", none());
    assert_eq!(e.show(), "    |x");
    e.key("Backspace", none());
    assert_eq!(e.show(), "|x");
    e.key("Backspace", none());
    assert_eq!(e.show(), "|x");
}

#[test]
fn home_is_smart_and_end_goes_to_the_end() {
    let mut e = Ed::new("    let| x");
    e.key("Home", none());
    assert_eq!(e.show(), "    |let x");
    e.key("Home", none());
    assert_eq!(e.show(), "|    let x");
    e.key("End", none());
    assert_eq!(e.show(), "    let x|");
    e.key("Home", shift());
    assert_eq!(e.show(), "    [let x]");
    e.key("End", ctrl());
    e.key("Home", ctrl_shift());
    assert_eq!(e.show(), "[    let x]");
    let mut e = Ed::new("  a|b");
    e.mac(
        "ArrowLeft",
        KeyModifiers {
            meta: true,
            ..none()
        },
    );
    assert_eq!(e.show(), "  |ab");
}

#[test]
fn words_and_lines_move_and_select() {
    let mut e = Ed::new("|let naïve = café");
    e.key("ArrowRight", ctrl());
    e.key("ArrowRight", ctrl_shift());
    assert_eq!(e.show(), "let[ naïve] = café");
    e.key("ArrowRight", none());
    assert_eq!(e.show(), "let naïve| = café");
    e.key("ArrowLeft", ctrl());
    assert_eq!(e.show(), "let |naïve = café");
    // On macOS the word modifier is Option.
    e.mac(
        "ArrowRight",
        KeyModifiers {
            alt: true,
            ..none()
        },
    );
    assert_eq!(e.show(), "let naïve| = café");
    // Word movement crosses lines.
    let mut e = Ed::new("a|\nb");
    e.key("ArrowRight", ctrl());
    assert_eq!(e.show(), "a\n|b");
    e.key("Backspace", ctrl());
    assert_eq!(e.show(), "a|b");
}

#[test]
fn up_and_down_keep_their_column() {
    let mut e = Ed::new("abcdef|\nab\nabcdefgh");
    e.key("ArrowDown", none());
    assert_eq!(e.show(), "abcdef\nab|\nabcdefgh");
    e.key("ArrowDown", none());
    assert_eq!(e.show(), "abcdef\nab\nabcdef|gh");
    e.key("ArrowDown", none());
    assert_eq!(e.show(), "abcdef\nab\nabcdefgh|");
    e.key("ArrowUp", shift());
    assert_eq!(e.show(), "abcdef\nab[\nabcdefgh]");
    let mut e = Ed::new("|1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12");
    e.key("PageDown", none());
    assert_eq!(e.b.selection().head, Pos::new(10, 0));
    e.key("PageUp", none());
    assert_eq!(e.b.selection().head, Pos::new(0, 0));
    e.key("ArrowUp", none());
    assert_eq!(e.b.selection().head, Pos::new(0, 0));
}

#[test]
fn every_grapheme_is_one_step() {
    let mut e = Ed::new("|e\u{301}\u{1F44D}\u{1F3FD}\u{1F1EF}\u{1F1F5}x");
    e.key("ArrowRight", none());
    assert_eq!(e.b.selection().head.col, 3);
    e.key("ArrowRight", none());
    assert_eq!(e.b.selection().head.col, 11);
    e.key("Delete", none());
    assert_eq!(e.b.to_text(), "e\u{301}\u{1F44D}\u{1F3FD}x");
    e.key("Backspace", none());
    assert_eq!(e.b.to_text(), "e\u{301}x");
    e.key("Backspace", none());
    assert_eq!(e.b.to_text(), "x");
}

#[test]
fn delete_joins_lines_and_takes_words() {
    let mut e = Ed::new("ab|\ncd");
    e.key("Delete", none());
    assert_eq!(e.show(), "ab|cd");
    let mut e = Ed::new("|foo bar");
    e.key("Delete", ctrl());
    assert_eq!(e.show(), "| bar");
    let mut e = Ed::new("end|");
    assert_eq!(e.key("Delete", none()), Outcome::None);
}

#[test]
fn undo_groups_typing_by_word_and_by_pause() {
    let mut e = Ed::new("|");
    e.typ("hello world");
    e.key("z", ctrl());
    assert_eq!(e.show(), "hello |");
    e.key("z", ctrl());
    assert_eq!(e.show(), "|");
    e.key("z", ctrl_shift());
    assert_eq!(e.show(), "hello |");
    e.key("y", ctrl());
    assert_eq!(e.show(), "hello world|");
    // A pause of a second starts a new step.
    let mut e = Ed::new("|");
    e.typ("ab");
    e.now += 2000;
    e.typ("cd");
    e.key("z", ctrl());
    assert_eq!(e.show(), "ab|");
    // Moving the caret ends the step.
    let mut e = Ed::new("|");
    e.typ("ab");
    e.key("ArrowLeft", none());
    e.key("ArrowRight", none());
    e.typ("cd");
    e.key("z", ctrl());
    assert_eq!(e.show(), "ab|");
    // Backspaces in a row are one step; a paste is one.
    let mut e = Ed::new("abcdef|");
    for _ in 0..3 {
        e.key("Backspace", none());
    }
    e.b.paste("XY", e.now);
    e.key("z", ctrl());
    assert_eq!(e.show(), "abc|");
    e.key("z", ctrl());
    assert_eq!(e.show(), "abcdef|");
    // A new edit after undo empties redo.
    e.typ("!");
    assert_eq!(e.key("y", ctrl()), Outcome::None);
}

#[test]
fn copy_cut_and_paste_with_and_without_a_selection() {
    let mut e = Ed::new("one\nt|wo\nthree");
    e.key("c", ctrl());
    assert_eq!(e.clip.read_text().as_deref(), Some("two\n"));
    e.key("ArrowDown", none());
    e.key("v", ctrl());
    // A line copied whole goes in above the caret's line.
    assert_eq!(e.show(), "one\ntwo\ntwo\nt|hree");
    e.key("x", ctrl());
    assert_eq!(e.show(), "one\ntwo\ntwo|");
    let mut e = Ed::new("|a\r\nb");
    e.key("End", shift());
    e.key("x", ctrl());
    assert_eq!(e.clip.read_text().as_deref(), Some("a"));
    e.clip.write_text("x\r\ny");
    e.key("v", ctrl());
    assert_eq!(e.b.to_text(), "x\r\ny\r\nb");
    e.key("a", ctrl());
    assert_eq!(e.b.selected_text(), "x\ny\nb");
}

#[test]
fn presses_place_select_words_and_lines_and_drag() {
    let mut e = Ed::new("|alpha beta\ngamma");
    e.b.press(Pos::new(0, 8), false, 1);
    assert_eq!(e.show(), "alpha be|ta\ngamma");
    e.b.drag_to(Pos::new(1, 2));
    assert_eq!(e.show(), "alpha be[ta\nga]mma");
    e.b.release();
    e.b.press(Pos::new(0, 1), true, 1);
    assert_eq!(e.show(), "a[lpha be]ta\ngamma");
    e.b.press(Pos::new(0, 7), false, 2);
    assert_eq!(e.show(), "alpha [beta]\ngamma");
    // A word drag grows by words.
    e.b.drag_to(Pos::new(0, 1));
    assert_eq!(e.show(), "[alpha beta]\ngamma");
    e.b.press(Pos::new(0, 3), false, 3);
    assert_eq!(e.show(), "[alpha beta\n]gamma");
    e.b.drag_to(Pos::new(1, 1));
    assert_eq!(e.show(), "[alpha beta\ngamma]");
}

#[test]
fn an_edit_from_outside_is_one_step_of_the_same_history() {
    let mut e = Ed::new("Row {}|");
    e.typ(" //");
    let out =
        e.b.edit(&[(Pos::new(0, 0), Pos::new(0, 3), "Column")], None);
    assert_eq!(out, Outcome::Edited);
    assert_eq!(e.show(), "Column {} //|");
    e.key("z", ctrl());
    assert_eq!(e.b.to_text(), "Row {} //");
    e.key("z", ctrl());
    assert_eq!(e.b.to_text(), "Row {}");
    e.key("y", ctrl());
    e.key("y", ctrl());
    assert_eq!(e.b.to_text(), "Column {} //");
}

#[test]
fn saving_marks_the_state_and_undo_back_to_it_is_clean() {
    let mut e = Ed::new("|");
    assert!(!e.b.modified());
    e.typ("x");
    assert!(e.b.modified());
    e.b.mark_saved();
    assert!(!e.b.modified());
    e.now += 5000;
    e.typ("y");
    assert!(e.b.modified());
    e.key("z", ctrl());
    assert!(!e.b.modified());
}

#[test]
fn an_edit_replayed_changes_the_text_and_leaves_no_step() {
    let mut b = Buffer::new("Row {}", None);
    b.mark_saved();
    let columns = [(Pos::new(0, 0), Pos::new(0, 3), "Column")];
    assert!(matches!(b.replay(&columns), Outcome::Edited));
    assert_eq!(b.to_text(), "Column {}");
    assert_eq!(b.can_undo_redo(), (false, false));
    assert!(b.modified());
    // One that changes nothing is none.
    let same = [(Pos::new(0, 0), Pos::new(0, 6), "Column")];
    assert!(matches!(b.replay(&same), Outcome::None));
}

#[test]
fn colours_follow_their_lines_and_late_semantic_colours_are_carried_over() {
    let mut b = Buffer::new("let a = 1\nlet b = 2", Some(Arc::new(super::super::Byld)));
    let mut out = Vec::new();
    b.line_runs(1, &mut out);
    assert_eq!(out[0], (0, 3, 1));
    let v = b.version();
    // A line is inserted above, after the semantic pass read the text.
    b.set_selection(Selection::caret(Pos::new(0, 0)));
    b.type_text("x", 0);
    b.newline(0);
    let taken = b.set_semantic(v, vec![vec![Span::new(4, 5, 4)], vec![Span::new(4, 5, 4)]]);
    assert!(taken);
    // The line typed into lost its semantic colours; the other kept them,
    // one line further down.
    b.line_runs(2, &mut out);
    assert!(out.contains(&(4, 5, 4)), "{out:?}");
    b.line_runs(1, &mut out);
    assert!(!out.contains(&(4, 5, 4)), "{out:?}");
    // A layer for a text the log no longer reaches is refused.
    assert!(!b.set_semantic(v + 100, Vec::new()));
}

#[test]
fn marks_move_with_the_text() {
    let mut b = Buffer::new("aaa\nbbb", None);
    let v = b.version();
    b.set_selection(Selection::caret(Pos::new(0, 0)));
    b.newline(0);
    let mark = Mark {
        start: Pos::new(1, 1),
        end: Pos::new(1, 2),
        severity: Severity::Error,
        message: "bad".into(),
    };
    assert!(b.set_marks(v, vec![mark]));
    assert_eq!(b.marks()[0].start, Pos::new(2, 1));
    b.set_selection(Selection::caret(Pos::new(2, 0)));
    b.type_text("zz", 0);
    assert_eq!(b.marks()[0].start, Pos::new(2, 3));
    assert_eq!(
        b.mark_at(Pos::new(2, 4)).map(|m| m.message.as_str()),
        Some("bad")
    );
    assert!(b.mark_at(Pos::new(2, 0)).is_none());
}

#[test]
fn find_matches_case_and_whole_words() {
    let b = Buffer::new("Text text TEXT\ncontext İx", None);
    assert_eq!(b.find("text", false, false, 100).len(), 4);
    assert_eq!(b.find("text", true, false, 100).len(), 2);
    assert_eq!(b.find("text", false, true, 100).len(), 3);
    assert_eq!(
        b.find("x", false, true, 100),
        Vec::<(Pos, Pos)>::new(),
        "x is inside words only"
    );
    // A lowercase form longer than its letter still maps back to the line.
    let m = b.find("i̇x", false, false, 10);
    assert_eq!(m, vec![(Pos::new(1, 8), Pos::new(1, 11))]);
}

#[test]
fn the_editor_claims_its_keys_and_leaves_the_rest_to_shortcuts() {
    assert!(Buffer::claims("Tab", shift(), LINUX));
    assert!(!Buffer::claims("Tab", ctrl(), LINUX));
    assert!(Buffer::claims("z", ctrl(), LINUX));
    assert!(!Buffer::claims("s", ctrl(), LINUX));
    assert!(!Buffer::claims("F2", none(), LINUX));
    assert!(Buffer::claims("Enter", none(), LINUX));
    // Back and Forward are the program's, with the caret in the code too.
    let both = |ctrl| KeyModifiers {
        ctrl,
        meta: !ctrl,
        alt: true,
        ..KeyModifiers::default()
    };
    assert!(!Buffer::claims("ArrowLeft", both(true), LINUX));
    assert!(!Buffer::claims("ArrowLeft", both(false), MAC));
    assert!(Buffer::claims("ArrowLeft", ctrl(), LINUX));
}

#[test]
fn a_pin_stays_with_its_line() {
    let mut b = Buffer::new("one\n    two\nthree\nfour", None);
    let pin = |id, line| Pin { id, line };
    let at = |b: &Buffer| b.pins().iter().map(|p| (p.id, p.line)).collect::<Vec<_>>();
    b.set_pins([pin(1, 1), pin(2, 3), pin(3, 9)]);
    assert_eq!(at(&b), [(1, 1), (2, 3)], "there is no tenth line");

    // A line put before it, at its first column and inside its indentation,
    // pushes it down; one put after it does not.
    b.edit(&[(Pos::new(1, 0), Pos::new(1, 0), "new\n")], None);
    assert_eq!(at(&b), [(1, 2), (2, 4)]);
    b.edit(&[(Pos::new(2, 4), Pos::new(2, 4), "\n    ")], None);
    assert_eq!(at(&b), [(1, 3), (2, 5)]);
    b.edit(&[(Pos::new(3, 7), Pos::new(3, 7), "\n    after")], None);
    assert_eq!(at(&b), [(1, 3), (2, 6)]);

    // Lines in place of as many are the same ones.
    b.edit(&[(Pos::new(2, 0), Pos::new(4, 0), "a\nb\n")], None);
    assert_eq!(at(&b), [(1, 3), (2, 6)]);
    // One joined with the line over it is on that one.
    b.edit(&[(Pos::new(2, 1), Pos::new(3, 0), "")], None);
    assert_eq!(at(&b), [(1, 2), (2, 5)]);
    // And one whose line is deleted is gone.
    b.edit(&[(Pos::new(2, 0), Pos::new(3, 0), "")], None);
    assert_eq!(at(&b), [(2, 4)]);
}

#[test]
fn sticky_headers_follow_the_lines_they_name() {
    let mut b = Buffer::new("View A() {\n    Row {\n        x\n    }\n}", None);
    let v = b.version();
    assert!(b.set_sticky(v, vec![vec![], vec![0], vec![0, 1], vec![0, 1], vec![0]]));
    assert_eq!(b.sticky_of(2), &[0, 1]);
    // A line added above moves every header below it.
    b.set_selection(Selection::caret(Pos::new(0, 0)));
    b.newline(0);
    assert_eq!(b.sticky_of(3), &[1, 2]);
    // A line typed into keeps its blocks until they are worked out again.
    b.set_selection(Selection::caret(Pos::new(3, 8)));
    b.type_text("y", 0);
    assert_eq!(b.sticky_of(3), &[1, 2]);
    // A layer worked out before the newline is carried over it.
    assert!(b.set_sticky(v, vec![vec![], vec![0], vec![0, 1], vec![0, 1], vec![0]]));
    assert_eq!(b.sticky_of(4), &[1, 2]);
}

/// A file read again changes what differs in it, and the caret stays where the
/// person had it.
#[test]
fn replacing_the_whole_text_keeps_the_caret_and_the_lines_that_are_the_same() {
    // The text, the caret, what replaces it, and where the caret is then.
    let cases = [
        ("a\nb\nc", (2, 1), "a\nx\ny\nc", (3, 1)),
        ("a\nb\nc", (0, 1), "a\nx\ny\nc", (0, 1)),
        ("a\nb\nc", (1, 1), "a\nc", (1, 1)),
        ("a\nb", (1, 1), "a\nb\nc", (1, 1)),
        ("a\nb", (1, 1), "x\na\nb", (2, 1)),
        ("a\na", (1, 0), "a\na\na", (1, 0)),
        ("a\nlong line\nc", (1, 9), "a\nl\nc", (1, 1)),
        ("a\nb", (1, 1), "", (0, 0)),
        ("", (0, 0), "a\nb\n", (0, 0)),
        ("a\nb", (1, 1), "a\r\nb\r\n", (1, 1)),
    ];
    for (text, (line, col), source, (to, at)) in cases {
        let mut b = Buffer::new(text, None);
        b.set_selection(Selection::caret(Pos::new(line, col)));
        b.replace_all(source);
        assert_eq!(b.to_text(), source, "{text:?} to {source:?}");
        assert_eq!(
            b.selection().head,
            Pos::new(to, at),
            "{text:?} to {source:?}"
        );
        b.undo();
        assert_eq!(b.to_text().replace("\r\n", "\n"), text);
    }
    let mut same = Buffer::new("a\nb", None);
    assert_eq!(same.replace_all("a\nb"), Outcome::None);
}

// ── what a person chooses of typing ─────────────────────────────────────

fn with(b: &mut Buffer, change: impl FnOnce(&mut Settings)) {
    let mut settings = b.settings();
    change(&mut settings);
    b.set_settings(settings);
}

#[test]
fn pairs_are_closed_put_round_and_stepped_over_each_by_its_own_setting() {
    let typed = |text: &str, sel: (usize, usize), key: &str, set: fn(&mut Settings)| {
        let mut b = Buffer::new(text, None);
        with(&mut b, set);
        b.set_selection(Selection::new(Pos::new(0, sel.0), Pos::new(0, sel.1)));
        b.type_text(key, 0);
        b.to_text()
    };
    assert_eq!(typed("", (0, 0), "(", |_| {}), "()");
    assert_eq!(typed("", (0, 0), "(", |s| s.pairs = false), "(");
    assert_eq!(typed("ab", (0, 2), "(", |s| s.pairs = false), "(ab)");
    assert_eq!(typed("ab", (0, 2), "(", |s| s.surround = false), "(");
    assert_eq!(typed("()", (1, 1), ")", |s| s.pairs = false), "()");
    assert_eq!(typed("()", (1, 1), ")", |s| s.step_over = false), "())");
}

#[test]
fn a_new_line_is_as_far_in_as_it_is_told() {
    let entered = |new_line: NewLine| {
        let mut b = Buffer::new("  a {", None);
        with(&mut b, |s| s.new_line = new_line);
        b.set_selection(Selection::caret(Pos::new(0, 5)));
        b.newline(0);
        b.to_text()
    };
    assert_eq!(entered(NewLine::Code), "  a {\n    ");
    assert_eq!(entered(NewLine::Same), "  a {\n  ");
    assert_eq!(entered(NewLine::Flat), "  a {\n");
}

#[test]
fn enter_goes_on_with_a_comment_and_ends_an_empty_one() {
    let entered = |text: &str, col: usize| {
        let mut b = Buffer::new(text, None);
        b.set_language(None, Some("//".into()));
        with(&mut b, |s| s.extend_comment = true);
        b.set_selection(Selection::caret(Pos::new(0, col)));
        b.newline(0);
        b.to_text()
    };
    assert_eq!(entered("  // so", 7), "  // so\n  // ");
    assert_eq!(entered("/// what it is", 8), "/// what\n///  it is");
    assert_eq!(entered("  // ", 5), "  ");
    assert_eq!(entered("  // so", 2), "\n  // so");
    assert_eq!(entered("a // so", 7), "a // so\n");
}

#[test]
fn lines_pasted_go_as_far_in_as_where_they_are_put() {
    let pasted = |line: &str, text: &str, fit: bool| {
        let mut b = Buffer::new(line, None);
        with(&mut b, |s| s.fit_paste = fit);
        b.set_selection(Selection::caret(Pos::new(0, line.len())));
        b.paste(text, 0);
        b.to_text()
    };
    let block = "    if a {\n        b\n\n    }";
    assert_eq!(pasted("  ", block, true), "  if a {\n      b\n\n  }");
    assert_eq!(pasted("  ", block, false), format!("  {block}"));
    // Copied from where its first line has code before it.
    assert_eq!(
        pasted("  x = ", "f {\n        b\n    }", true),
        "  x = f {\n      b\n  }"
    );
}

#[test]
fn what_is_selected_is_taken_elsewhere_in_one_step() {
    let moved = |from: (usize, usize), to: usize, copy: bool| {
        let mut b = Buffer::new("one two three", None);
        b.set_selection(Selection::new(Pos::new(0, from.0), Pos::new(0, from.1)));
        let outcome = b.move_selected(Pos::new(0, to), copy, 0);
        let (text, selected) = (b.to_text(), b.selected_text());
        if outcome == Outcome::Edited {
            b.undo();
            assert_eq!(b.to_text(), "one two three");
        }
        (text, selected)
    };
    let both = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(moved((0, 4), 8, false), both("two one three", "one "));
    assert_eq!(moved((8, 13), 0, false), both("threeone two ", "three"));
    assert_eq!(moved((0, 4), 8, true), both("one two one three", "one "));
    assert_eq!(moved((0, 4), 2, false), both("one two three", "one "));
}

// ── rows ────────────────────────────────────────────────────────────────

#[test]
fn up_and_down_go_by_rows_where_lines_are_cut() {
    let mut b = Buffer::new("  aa bb cc dd ee\nend", None);
    b.set_wrapping(Some(Wrapping {
        columns: 10,
        hang: Hang::Same,
    }));
    // "  aa bb cc " / "  dd ee" / "end"
    assert_eq!(b.rows().len(), 3);
    b.set_selection(Selection::caret(Pos::new(0, 6)));
    let mut clip = byard_core::MemoryClipboard::new();
    let mut at = |b: &mut Buffer, key: &str| {
        b.key(
            key,
            KeyModifiers::default(),
            Keymap::here(),
            &mut clip,
            0,
            1,
        );
        let head = b.selection().head;
        (head.line, head.col)
    };
    assert_eq!(at(&mut b, "ArrowDown"), (0, 15));
    assert_eq!(at(&mut b, "ArrowDown"), (1, 3));
    // The column it had is kept past a short line.
    assert_eq!(at(&mut b, "ArrowUp"), (0, 15));
    assert_eq!(at(&mut b, "ArrowUp"), (0, 6));
    assert_eq!(at(&mut b, "ArrowUp"), (0, 0));
    b.type_text("0123456789 ", 0);
    assert_eq!(b.rows().len(), 4);
    b.set_wrapping(None);
    assert_eq!(b.rows().len(), 2);
}

#[test]
fn brackets_are_counted_from_the_top_and_not_in_a_text() {
    let mut b = Buffer::new(
        "a {\n b(\"(\", [1]) // {\n}\n",
        Some(std::sync::Arc::new(crate::code::Byld)),
    );
    let on = |b: &mut Buffer, i: usize| {
        let mut out = Vec::new();
        b.brackets_on(i, &mut out);
        out
    };
    assert_eq!(on(&mut b, 2), [(0, 0)]);
    assert_eq!(on(&mut b, 1), [(2, 1), (8, 2), (10, 2), (11, 1)]);
    b.edit(&[(Pos::new(0, 2), Pos::new(0, 3), "")], None);
    assert_eq!(on(&mut b, 1), [(2, 0), (8, 1), (10, 1), (11, 0)]);
}

fn put_in(ed: &mut Ed, snippet: &str) {
    let at = ed.b.selection().head;
    ed.b.insert_snippet(at, at, &Snippet::read(snippet));
}

#[test]
fn a_snippet_is_filled_in_place_after_place() {
    let mut ed = Ed::new("mod a {\n    |\n}");
    put_in(&mut ed, "fn ${1:name}($2) {\n\t$0\n}");
    assert_eq!(
        ed.b.to_text(),
        "mod a {\n    fn name() {\n        \n    }\n}"
    );
    assert_eq!(ed.b.selected_text(), "name");
    ed.typ("run");
    ed.key("Tab", none());
    ed.typ("n: u8");
    // Back in the first, as it is now.
    ed.key("Tab", shift());
    assert_eq!(ed.b.selected_text(), "run");
    ed.key("Tab", none());
    assert_eq!(ed.b.selected_text(), "n: u8");
    ed.key("Tab", none());
    assert!(!ed.b.is_filling());
    assert_eq!(ed.b.selection(), Selection::caret(Pos::new(2, 8)));
    // It is filled in: Tab indents again.
    ed.key("Tab", none());
    assert_eq!(
        ed.b.to_text(),
        "mod a {\n    fn run(n: u8) {\n            \n    }\n}"
    );
}

#[test]
fn places_side_by_side_keep_apart_and_one_shown_twice_is_the_same() {
    let mut ed = Ed::new("|");
    put_in(&mut ed, "$1$2 = $1;$0");
    ed.typ("ab");
    ed.key("Tab", none());
    ed.typ("cd");
    assert_eq!(ed.b.to_text(), "abcd = ab;");
    ed.key("Tab", none());
    assert_eq!(ed.b.selection(), Selection::caret(Pos::new(0, 10)));
}

#[test]
fn leaving_a_snippet_or_undoing_it_ends_it() {
    let mut ed = Ed::new("one\n|");
    put_in(&mut ed, "a($1)$0");
    ed.b.set_selection(Selection::caret(Pos::new(0, 0)));
    ed.key("Tab", none());
    assert_eq!(ed.b.to_text(), "    one\na()");

    let mut ed = Ed::new("|");
    put_in(&mut ed, "a(${1:b})$0");
    ed.typ("c");
    ed.key("z", ctrl());
    assert_eq!(ed.b.to_text(), "a(b)");
    ed.key("z", ctrl());
    assert_eq!(ed.b.to_text(), "");
    assert!(!ed.b.is_filling());
}

#[test]
fn lines_become_comments_and_code_again() {
    let mut b = Buffer::new("a {\n    b\n\n  c\n}\n", None);
    assert_eq!(b.toggle_comment(0), Outcome::None);
    b.set_language(None, Some("//".into()));
    b.set_selection(Selection::new(Pos::new(1, 5), Pos::new(4, 0)));
    assert_eq!(b.toggle_comment(0), Outcome::Edited);
    assert_eq!(b.to_text(), "a {\n  //   b\n\n  // c\n}\n");
    assert_eq!(b.selection().anchor, Pos::new(1, 8));
    b.toggle_comment(0);
    assert_eq!(b.to_text(), "a {\n    b\n\n  c\n}\n");
    // One that is not is enough for all to become one.
    b.set_selection(Selection::caret(Pos::new(0, 0)));
    b.toggle_comment(0);
    b.set_selection(Selection::new(Pos::new(0, 0), Pos::new(1, 1)));
    b.toggle_comment(0);
    assert_eq!(b.to_text(), "// // a {\n//     b\n\n  c\n}\n");
    b.undo();
    assert_eq!(b.to_text(), "// a {\n    b\n\n  c\n}\n");
}
