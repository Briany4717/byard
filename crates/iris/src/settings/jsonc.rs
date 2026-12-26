//! JSON as a person writes it: with comments and a comma after the last item.
//!
//! What is read is a value. What is written is the same text with one member
//! changed, so the comments, the order and the spaces of whoever wrote the
//! file stay as they are.

use std::ops::Range;

use serde_json::Value;

/// The value `text` holds, or what is wrong with it, with its line.
///
/// # Errors
///
/// A line to read when it is no JSON.
pub fn read(text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    serde_json::from_str(&plain(text)).map_err(|e| {
        let says = e.to_string();
        let says = says.split(" at line ").next().unwrap_or_default();
        format!("line {}: {says}", e.line())
    })
}

/// `text` with its comments and the commas JSON has no place for written as
/// spaces, so every place in it is still where it was.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut comma: Option<usize> = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let taken = match c {
            '"' => string_len(rest),
            '/' if rest.starts_with("//") => rest.find('\n').unwrap_or(rest.len()),
            '/' if rest.starts_with("/*") => rest.find("*/").map_or(rest.len(), |end| end + 2),
            c => c.len_utf8(),
        };
        let (piece, after) = rest.split_at(taken);
        rest = after;
        if piece.starts_with("//") || piece.starts_with("/*") {
            out.extend(piece.bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }));
            continue;
        }
        match c {
            ',' => comma = Some(out.len()),
            ']' | '}' => {
                if let Some(at) = comma.take() {
                    out.replace_range(at..=at, " ");
                }
            }
            c if c.is_whitespace() => {}
            _ => comma = None,
        }
        out.push_str(piece);
    }
    out
}

/// How long the string `text` begins with is, with its quotes.
fn string_len(text: &str) -> usize {
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return i + 1,
            _ => {}
        }
    }
    text.len()
}

/// One member of an object: where its name and its value are.
struct Member {
    name: String,
    whole: Range<usize>,
    value: Range<usize>,
}

/// Reads over `plain` text, whose places are those of the text itself.
struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn space(&mut self) {
        let rest = &self.text[self.at..];
        self.at += rest.len() - rest.trim_start().len();
    }

    fn take(&mut self, c: char) -> Option<()> {
        self.space();
        self.text[self.at..]
            .starts_with(c)
            .then(|| self.at += c.len_utf8())
    }

    /// Over one value, giving where it is.
    fn value(&mut self) -> Option<Range<usize>> {
        self.space();
        let start = self.at;
        match self.text[start..].chars().next()? {
            '"' => self.at += string_len(&self.text[start..]),
            open @ ('{' | '[') => {
                let mut depth = 0_usize;
                let close = if open == '{' { '}' } else { ']' };
                while let Some(c) = self.text[self.at..].chars().next() {
                    self.at += if c == '"' {
                        string_len(&self.text[self.at..])
                    } else {
                        c.len_utf8()
                    };
                    depth += usize::from(c == open);
                    if c == close {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
            }
            _ => {
                let rest = &self.text[start..];
                let end = rest.find(|c: char| ",]}".contains(c) || c.is_whitespace());
                self.at += end.unwrap_or(rest.len());
            }
        }
        Some(start..self.at)
    }

    /// The members of the object that begins here, and where its last brace is.
    fn members(&mut self) -> Option<(Vec<Member>, usize)> {
        self.take('{')?;
        let mut members = Vec::new();
        loop {
            self.space();
            if self.take('}').is_some() {
                return Some((members, self.at - 1));
            }
            let name = self.value()?;
            let said = serde_json::from_str(&self.text[name.start..name.end]).ok()?;
            self.take(':')?;
            let value = self.value()?;
            members.push(Member {
                name: said,
                whole: name.start..value.end,
                value,
            });
            let _ = self.take(',');
        }
    }
}

/// `text` with `value` at `path`, or without the member there when it is
/// `None`. `None` when `text` is no object.
#[must_use]
pub fn with(text: &str, path: &[&str], value: Option<&Value>) -> Option<String> {
    let text = if text.trim().is_empty() { "{}\n" } else { text };
    let clean = plain(text);
    let mut reader = Reader {
        text: &clean,
        at: clean.len() - clean.trim_start().len(),
    };
    let mut depth = 0;
    loop {
        let (name, under) = (path.get(depth)?, &path[depth + 1..]);
        let (members, close) = reader.members()?;
        depth += 1;
        let Some(member) = members.iter().find(|m| m.name == *name) else {
            let Some(value) = value else {
                return Some(text.to_string());
            };
            return Some(added(
                text, &clean, &members, close, depth, name, under, value,
            ));
        };
        if under.is_empty() {
            return Some(match value {
                Some(value) => {
                    let mut out = text.to_string();
                    out.replace_range(member.value.start..member.value.end, &shown(value, depth));
                    out
                }
                None => removed(text, &clean, member),
            });
        }
        if !clean[member.value.start..].starts_with('{') {
            // What is there is no object, so nothing in it is lost.
            let value = value?;
            let mut out = text.to_string();
            out.replace_range(
                member.value.start..member.value.end,
                &nested(under, value, depth),
            );
            return Some(out);
        }
        reader.at = member.value.start;
    }
}

/// `value` as text, its lines `depth` levels in.
fn shown(value: &Value, depth: usize) -> String {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    match value {
        // A list of a few words is read better on one line.
        Value::Array(items) if items.iter().all(|i| !i.is_object() && !i.is_array()) => {
            let items: Vec<String> = items.iter().map(ToString::to_string).collect();
            format!("[{}]", items.join(", "))
        }
        _ => text.replace('\n', &format!("\n{}", "  ".repeat(depth))),
    }
}

/// `value` inside of an object for each name of `under`.
fn nested(under: &[&str], value: &Value, depth: usize) -> String {
    let Some((name, rest)) = under.split_first() else {
        return shown(value, depth);
    };
    let (inner, outer) = ("  ".repeat(depth + 1), "  ".repeat(depth));
    let name = Value::from(*name);
    format!(
        "{{\n{inner}{name}: {}\n{outer}}}",
        nested(rest, value, depth + 1)
    )
}

#[allow(clippy::too_many_arguments)]
fn added(
    text: &str,
    clean: &str,
    members: &[Member],
    close: usize,
    depth: usize,
    name: &str,
    under: &[&str],
    value: &Value,
) -> String {
    let written = format!("{}: {}", Value::from(name), nested(under, value, depth));
    let mut out = text.to_string();
    let Some(last) = members.last() else {
        let (inner, outer) = ("  ".repeat(depth), "  ".repeat(depth - 1));
        // What is between the braces may be a comment.
        let kept = text[..close].trim_end().len();
        out.replace_range(kept..close, &format!("\n{inner}{written}\n{outer}"));
        return out;
    };
    // In a line of its own as deep as the one before it.
    let line = text[..last.whole.start].rfind('\n').map_or(0, |at| at + 1);
    let lead = &text[line..last.whole.start];
    let before = if lead.trim().is_empty() && line > 0 {
        format!("\n{lead}")
    } else {
        " ".to_string()
    };
    let after = &text[last.whole.end..close];
    // `plain` keeps no trace of a comma that JSON has no place for.
    let has_comma =
        after.trim_start().starts_with(',') || clean[last.whole.end..close].contains(',');
    let mut at = last.whole.end;
    if has_comma {
        at += after.find(',').unwrap_or_default() + 1;
    }
    // Past the comment at the end of its line, which is the one before's.
    let to_end = text[at..close].find('\n').unwrap_or_default();
    if clean[at..at + to_end].trim().is_empty() {
        at += to_end;
    }
    let comma = if has_comma { "," } else { "" };
    out.insert_str(at, &format!("{before}{written}{comma}"));
    if !has_comma {
        out.insert(last.whole.end, ',');
    }
    out
}

/// `text` without `member`, its line and the comma it needed.
fn removed(text: &str, clean: &str, member: &Member) -> String {
    let (mut start, mut end) = (member.whole.start, member.whole.end);
    let after = &text[end..];
    let gap = after.len() - after.trim_start_matches([' ', '\t']).len();
    let has_comma = after[gap..].starts_with(',');
    if has_comma {
        end += gap + 1;
    }
    let line = text[..start].rfind('\n').map(|at| at + 1);
    if let Some(line) = line.filter(|line| text[*line..start].trim().is_empty()) {
        // The line goes too, when there is nothing else on it.
        if text[end..]
            .lines()
            .next()
            .is_none_or(|rest| rest.trim().is_empty())
        {
            start = line.saturating_sub(1);
        }
    }
    let mut out = text.to_string();
    out.replace_range(start..end, "");
    // The last one of an object has no comma after it: the one before it goes.
    if !has_comma {
        let kept = clean[..start].trim_end();
        if kept.ends_with(',') {
            out.replace_range(kept.len() - 1..kept.len(), "");
        }
    }
    out
}

#[cfg(test)]
mod tests;
