//! Where a line that overruns [`MAX_WIDTH`] is broken (RFC-0044 §2).
//!
//! The printer prints the file; this reads where each token landed and, for
//! every line that is too long, picks one place to break it. The outermost
//! bracket level wins. At that level things written side by side in a block
//! come apart first, then binary operators, the loosest ones, each put at the
//! start of a line, and then a bracket: a list goes one item a line with a
//! trailing comma (a list of nothing but literals fills its lines instead) and
//! a block one statement a line. The file is printed again with those breaks
//! until no line has one left to take.
//!
//! The language ignores line breaks between these tokens, so no choice made
//! here changes what a file means; the safety check in [`super::super::format`]
//! holds it to that anyway.

use std::collections::BTreeSet;

use super::{INDENT, K, Role, kind_of};
use crate::diagnostics::Span;
use crate::fmt::MAX_WIDTH;
use crate::lexer::{Piece, Token};

/// The breaks decided so far.
#[derive(Default)]
pub(super) struct Plan {
    /// Pieces that start a line.
    pub(super) before: BTreeSet<usize>,
    /// Closers of the lists broken one item a line: each takes a trailing
    /// comma.
    pub(super) lists: BTreeSet<usize>,
}

/// Where a token was printed.
#[derive(Clone, Copy)]
pub(super) struct Mark {
    /// Its index in the pieces.
    pub(super) piece: usize,
    /// The output line it starts on.
    pub(super) line: usize,
    /// The column it starts at.
    pub(super) start: usize,
    /// The column just past it.
    pub(super) end: usize,
    pub(super) role: Role,
}

/// An open bracket and what is directly inside it, as indices into the marks.
struct Group {
    open: usize,
    close: usize,
    /// How many brackets are around it.
    depth: usize,
    /// The commas that separate its items.
    commas: Vec<usize>,
    /// Whether it can be written one item a line with a trailing comma.
    list: bool,
    /// For a block of statements, the mark of its first one.
    body: Option<usize>,
}

/// How loosely a binary operator binds, loosest first; `None` for a token
/// that is not one.
pub(super) fn looseness(token: &Token, role: Role) -> Option<u8> {
    Some(match token {
        Token::With => 0,
        Token::Question if role == Role::Plain => 1,
        Token::Colon if role == Role::TernaryColon => 1,
        Token::PipePipe => 2,
        Token::AmpAmp => 3,
        Token::EqEq | Token::BangEq | Token::LtEq | Token::GtEq => 4,
        Token::Lt | Token::Gt if role == Role::Plain => 4,
        Token::QuestionQuestion | Token::Merge => 5,
        Token::Plus | Token::Minus if role == Role::Plain => 6,
        Token::Star | Token::Slash | Token::Percent => 7,
        _ => return None,
    })
}

struct Layout<'p, 's> {
    pieces: &'p [(Piece<'s>, Span)],
    marks: &'p [Mark],
    groups: Vec<Group>,
    /// For each mark, the group directly around it.
    around: Vec<Option<usize>>,
    /// For each mark that opens or separates the items of a group, that group.
    owns: Vec<Option<usize>>,
}

impl<'p, 's> Layout<'p, 's> {
    fn new(pieces: &'p [(Piece<'s>, Span)], marks: &'p [Mark]) -> Self {
        let mut layout = Self {
            pieces,
            marks,
            groups: Vec::new(),
            around: vec![None; marks.len()],
            owns: vec![None; marks.len()],
        };
        let mut stack: Vec<usize> = Vec::new();
        let mut in_pipes = false;
        let mut generics = 0u32;
        for (m, mark) in marks.iter().enumerate() {
            let k = kind_of(layout.token(m));
            let closer = matches!(k, K::RParen | K::RBrack | K::RBrace);
            if closer {
                if let Some(g) = stack.pop() {
                    layout.groups[g].close = m;
                }
            }
            layout.around[m] = stack.last().copied();
            match mark.role {
                Role::PipeOpen => in_pipes = true,
                Role::PipeClose => in_pipes = false,
                Role::GenOpen => generics += 1,
                Role::GenClose => generics = generics.saturating_sub(1),
                _ => {}
            }
            if matches!(k, K::LParen | K::LBrack | K::LBrace | K::HashBrack) {
                layout.owns[m] = Some(layout.groups.len());
                stack.push(layout.groups.len());
                layout.groups.push(Group {
                    open: m,
                    close: m,
                    depth: stack.len() - 1,
                    commas: Vec::new(),
                    list: false,
                    body: None,
                });
            } else if k == K::Comma && !in_pipes && generics == 0 {
                if let Some(&g) = stack.last() {
                    layout.groups[g].commas.push(m);
                    layout.owns[m] = Some(g);
                }
            }
        }
        for g in 0..layout.groups.len() {
            layout.groups[g].list = layout.is_list(&layout.groups[g]);
            layout.groups[g].body = layout.body_of(&layout.groups[g]);
        }
        layout
    }

    fn token(&self, m: usize) -> &'p Token {
        match &self.pieces[self.marks[m].piece].0 {
            Piece::Token(t) => t,
            // Only tokens are marked.
            Piece::Trivia(_) => &Token::Comma,
        }
    }

    /// Whether a group is a list the parser lets end in a comma: arguments or
    /// parameters, a list or map, a tuple, or a record.
    fn is_list(&self, group: &Group) -> bool {
        let (open, close) = (group.open, group.close);
        if close <= open + 1 {
            return false;
        }
        let before = open.checked_sub(1).map(|m| (self.token(m), self.marks[m]));
        let follows_operand = before.is_some_and(|(t, mark)| {
            let k = kind_of(t);
            matches!(k, K::Word | K::RParen | K::RBrack) || mark.role == Role::GenClose
        });
        let called =
            follows_operand && !matches!(before, Some((Token::Ident(w), _)) if w.as_str() == "if");
        match kind_of(self.token(open)) {
            K::LParen => called || !group.commas.is_empty(),
            // After an operand a `[` indexes it.
            K::LBrack => !follows_operand,
            K::LBrace => {
                matches!(self.token(open + 1), Token::DotDot)
                    || (open + 2 < close && matches!(self.token(open + 2), Token::Colon))
            }
            _ => false,
        }
    }

    /// Where the statements of a `{ … }` that is not a list start: after the
    /// brace, or after the `|…|` of its parameters. `None` for anything else,
    /// and for a block with nothing in it.
    fn body_of(&self, group: &Group) -> Option<usize> {
        if group.list || kind_of(self.token(group.open)) != K::LBrace {
            return None;
        }
        let mut first = group.open + 1;
        if first < group.close && self.marks[first].role == Role::PipeOpen {
            first = (first..group.close).find(|&m| self.marks[m].role == Role::PipeClose)? + 1;
        }
        (first < group.close).then_some(first)
    }

    /// The marks that must start a line for a list to be one item a line, or a
    /// block one statement a line.
    fn item_breaks(&self, group: &Group) -> Vec<usize> {
        let mut breaks = Vec::new();
        if let Some(first) = group.body {
            breaks.push(first);
            breaks.extend((first + 1..group.close).filter(|&m| {
                self.juxtaposed(m)
                    && self.around[m].is_some_and(|g| self.groups[g].open == group.open)
            }));
        } else {
            breaks.push(group.open + 1);
            breaks.extend(
                group
                    .commas
                    .iter()
                    .map(|&c| c + 1)
                    .filter(|&m| m != group.close),
            );
        }
        breaks.push(group.close);
        breaks
    }

    fn starts_a_line(&self, m: usize) -> bool {
        m == 0 || self.marks[m - 1].line != self.marks[m].line
    }

    /// Whether the mark `m` starts a statement written after another in the
    /// same block, as the `close()` of `line(…) close()` or the `tab` of
    /// `done = false tab = "all"`.
    fn juxtaposed(&self, m: usize) -> bool {
        let in_block = self.around[m].is_some_and(|g| {
            let group = &self.groups[g];
            !group.list && kind_of(self.token(group.open)) == K::LBrace
        });
        if !in_block || m == 0 || !matches!(self.token(m), Token::Ident(_)) {
            return false;
        }
        let before = kind_of(self.token(m - 1));
        let ended = matches!(before, K::RParen | K::RBrack | K::RBrace | K::Lit | K::Incr);
        match self.marks.get(m + 1).map(|_| self.token(m + 1)) {
            Some(
                Token::Eq | Token::PlusEq | Token::MinusEq | Token::PlusPlus | Token::MinusMinus,
            ) => ended || before == K::Word,
            Some(Token::LParen) => ended,
            _ => false,
        }
    }

    /// Whether `group` is a `[ … ]` of literals and nothing else.
    fn is_table(&self, group: &Group) -> bool {
        kind_of(self.token(group.open)) == K::LBrack
            && (group.open + 1..group.close).all(|m| {
                matches!(kind_of(self.token(m)), K::Lit | K::Comma)
                    || self.marks[m].role == Role::Unary
            })
    }

    /// Breaks a table: its brackets from its items, and then each line of
    /// items before the one that would overrun it.
    fn fill(&self, group: &Group, indent: usize, plan: &mut Plan) {
        let items = self.item_breaks(group);
        let opened = self.starts_a_line(group.open + 1);
        // The level the items are on: the line's own if it is already inside.
        let level = if opened { indent } else { indent + INDENT };
        let mut col = level;
        plan.before.insert(self.marks[group.open + 1].piece);
        for pair in items.windows(2) {
            let (from, next) = (pair[0], pair[1]);
            // The item and its comma.
            let width = (self.marks[next - 1].end + usize::from(next == group.close))
                .saturating_sub(self.marks[from].start);
            let fresh = from != items[0] && self.starts_a_line(from);
            if fresh {
                col = level;
            }
            if col > level && col + 1 + width > MAX_WIDTH {
                plan.before.insert(self.marks[from].piece);
                col = level;
            }
            col += width + usize::from(col > level);
        }
        plan.before.insert(self.marks[group.close].piece);
        plan.lists.insert(self.marks[group.close].piece);
    }

    /// The `{ … }` of a `style` value, where a line break separates two
    /// attributes as well as a comma does, so none is added.
    fn is_style(&self, group: &Group) -> bool {
        group.open > 0 && matches!(self.token(group.open - 1), Token::Style)
    }

    /// Whether what overruns the line made of `line` is, at least in part,
    /// inside `group`.
    fn overruns(&self, group: &Group, line: &[usize]) -> bool {
        let close = self.marks[group.close];
        if close.line != self.marks[group.open].line || !line.contains(&group.open) {
            return true;
        }
        // Only closers and commas after it: what overruns is the group's.
        let end = line
            .iter()
            .skip_while(|&&m| m <= group.close)
            .try_fold(close.end, |_, &m| {
                matches!(
                    kind_of(self.token(m)),
                    K::RParen | K::RBrack | K::RBrace | K::Comma
                )
                .then_some(self.marks[m].end)
            })
            .unwrap_or(close.end);
        end > MAX_WIDTH
    }

    /// Whether breaking `group`, on the line made of `line`, shortens what
    /// overruns it.
    fn helps(&self, group: &Group, line: &[usize], indent: usize) -> bool {
        let close = self.marks[group.close];
        let open = self.marks[group.open];
        if close.line != open.line || !line.contains(&group.open) {
            return group.list;
        }
        if !self.overruns(group, line) {
            return false;
        }
        if group.body.is_some() {
            return true;
        }
        let items = group
            .commas
            .iter()
            .filter(|&&c| c + 1 != group.close)
            .count()
            + 1;
        // A single item gains from a line of its own only if it can be broken
        // further there, or fits there.
        items > 1
            || (group.open + 1..group.close).any(|m| {
                self.owns[m].is_some_and(|g| self.groups[g].list)
                    || looseness(self.token(m), self.marks[m].role).is_some()
            })
            || indent + INDENT + (close.start - open.end) < MAX_WIDTH
    }

    /// Picks the break for one overlong line and adds it to `plan`.
    fn break_line(&self, line: &[usize], plan: &mut Plan) -> bool {
        let Some(&first) = line.first() else {
            return false;
        };
        let indent = self.marks[first].start;
        let operators: Vec<(usize, u8, usize)> = line
            .iter()
            .skip(1)
            .filter_map(|&m| {
                let rank = if self.juxtaposed(m) {
                    0
                } else {
                    looseness(self.token(m), self.marks[m].role)? + 1
                };
                let depth = self.around[m].map_or(0, |g| self.groups[g].depth + 1);
                Some((depth, rank, m))
            })
            .collect();
        let open: BTreeSet<usize> = line
            .iter()
            .filter_map(|&m| self.owns[m])
            .filter(|&g| {
                let group = &self.groups[g];
                (group.list || group.body.is_some())
                    && self
                        .item_breaks(group)
                        .into_iter()
                        .any(|m| !self.starts_a_line(m))
            })
            .collect();
        // First what the overrun is inside of; failing that, anything that
        // moves the end of the line down.
        let useful: Vec<(usize, u8, usize)> = operators
            .iter()
            .copied()
            .filter(|&(_, _, m)| {
                self.around[m].is_none_or(|g| self.overruns(&self.groups[g], line))
            })
            .collect();
        let mut brackets: Vec<usize> = open
            .iter()
            .copied()
            .filter(|&g| self.helps(&self.groups[g], line, indent))
            .collect();
        if brackets.is_empty() && useful.is_empty() {
            brackets = open
                .into_iter()
                .filter(|&g| !self.groups[g].commas.is_empty())
                .collect();
        }

        let operator = useful.iter().min().copied();
        // The outermost bracket; of two side by side, the wider.
        let bracket = brackets.into_iter().min_by_key(|&g| {
            let group = &self.groups[g];
            let width = self.marks[group.close]
                .end
                .saturating_sub(self.marks[group.open].start);
            (group.depth, usize::MAX - width)
        });
        // A bracket that comes before every operator beside it and overruns by
        // itself goes first: `[ … ] + rest` breaks the list, not before the `+`.
        let operator_first = |depth: usize, g: usize| {
            let group = &self.groups[g];
            let leads = useful
                .iter()
                .filter(|&&(d, _, _)| d == depth)
                .all(|&(_, _, m)| group.close < m);
            depth < group.depth
                || (depth == group.depth && !(leads && self.marks[group.close].end > MAX_WIDTH))
        };
        match (operator, bracket) {
            (Some((depth, rank, at)), bracket)
                if bracket.is_none_or(|g| operator_first(depth, g)) =>
            {
                for &(d, r, m) in &useful {
                    if d == depth && r == rank && self.around[m] == self.around[at] {
                        plan.before.insert(self.marks[m].piece);
                    }
                }
                true
            }
            (_, Some(g)) if self.is_table(&self.groups[g]) => {
                let size = plan.before.len();
                self.fill(&self.groups[g], indent, plan);
                plan.before.len() > size
            }
            (_, Some(g)) => {
                let group = &self.groups[g];
                for m in self.item_breaks(group) {
                    plan.before.insert(self.marks[m].piece);
                }
                // A word before parentheses need not be a call. A preview
                // result, for example, encloses exactly one expression.
                // Breaking it is safe, inventing its first comma is not.
                let single_paren =
                    matches!(self.token(group.open), Token::LParen) && group.commas.is_empty();
                if group.list && !single_paren && !self.is_style(group) {
                    plan.lists.insert(self.marks[group.close].piece);
                }
                true
            }
            _ => false,
        }
    }
}

/// Adds to `plan` a break for every printed line that overruns the width and
/// has one to take. `false` when nothing was added.
pub(super) fn extend(pieces: &[(Piece<'_>, Span)], marks: &[Mark], plan: &mut Plan) -> bool {
    if marks.iter().all(|m| m.end <= MAX_WIDTH) {
        return false;
    }
    let layout = Layout::new(pieces, marks);
    let size = (plan.before.len(), plan.lists.len());
    let mut from = 0;
    while from < marks.len() {
        let line = marks[from].line;
        let to = from + marks[from..].iter().take_while(|m| m.line == line).count();
        if marks[from..to].iter().any(|m| m.end > MAX_WIDTH) {
            let on_line: Vec<usize> = (from..to).collect();
            layout.break_line(&on_line, plan);
        }
        from = to;
    }
    size != (plan.before.len(), plan.lists.len())
}
