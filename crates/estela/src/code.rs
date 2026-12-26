//! The code of a drawing, coloured for the panel that shows it.

use byard::code::{Byld, Highlighter, Span, Style};

/// A piece of a line in one colour.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Run {
    /// Its text.
    pub text: String,
    /// Which of the colours of code it has.
    pub kind: i64,
}

/// A line of code.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Line {
    /// Which it is, from 1.
    pub number: i64,
    /// Its pieces.
    pub runs: Vec<Run>,
}

/// What the panel shows.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Code {
    /// What it is written as.
    pub kind: String,
    /// Its lines, as many as are worth showing.
    pub lines: Vec<Line>,
    /// How many there are.
    pub count: i64,
    /// How many letters.
    pub size: i64,
}

/// How many lines are shown. The rest is there when it is copied.
const MOST: usize = 600;

fn number(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// `text` as the panel shows it. What is byld is coloured as byld.
#[must_use]
pub fn shown(kind: &str, text: &str) -> Code {
    let mut state = 0;
    let mut spans = Vec::new();
    let lines = text
        .lines()
        .take(MOST)
        .enumerate()
        .map(|(i, line)| {
            spans.clear();
            if kind == "byld" {
                state = Byld.line(state, line, &mut spans);
            }
            Line {
                number: number(i + 1),
                runs: runs(line, &spans),
            }
        })
        .collect();
    Code {
        kind: kind.into(),
        lines,
        count: number(text.lines().count()),
        size: number(text.len()),
    }
}

fn runs(line: &str, spans: &[Span]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut put = |text: &str, style: Style| {
        if !text.is_empty() {
            out.push(Run {
                text: text.into(),
                kind: i64::from(style),
            });
        }
    };
    let mut at = 0;
    for span in spans {
        let (from, to) = (span.start as usize, span.end as usize);
        // A span that is not on the line says nothing of it.
        let (Some(before), Some(text)) = (line.get(at..from), line.get(from..to)) else {
            continue;
        };
        put(before, 0);
        put(text, span.style);
        at = to;
    }
    put(line.get(at..).unwrap_or_default(), 0);
    out
}

#[cfg(test)]
mod tests {
    use super::shown;

    #[test]
    fn a_line_keeps_all_its_letters() {
        let text = "View Sun() {\n    // light\n    Text(\"é {1 + 2}\") #[size: 12]\n}\n";
        let code = shown("byld", text);
        let back: Vec<String> = code
            .lines
            .iter()
            .map(|l| l.runs.iter().map(|r| r.text.as_str()).collect())
            .collect();
        assert_eq!(back, text.lines().collect::<Vec<_>>());
        assert!(code.lines[0].runs.iter().any(|r| r.kind != 0));
        assert_eq!(code.count, 4);
    }
}
