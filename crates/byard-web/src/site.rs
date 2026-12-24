//! The files around a program (RFC-0082 §8): the page it is shown on and the
//! script that loads it. `byard build --web` writes them.

use std::fmt::Write as _;

/// The script that loads the module and runs the programs of a page.
pub const LOADER: &str = include_str!("../site/byard.js");

const INDEX: &str = include_str!("../site/index.html");

/// What a page says of the program it shows.
#[derive(Clone, Copy, Debug)]
pub struct Page<'a> {
    /// The tab's title.
    pub title: &'a str,
    /// One line on what it is, for a search or a link's preview.
    pub summary: Option<&'a str>,
    /// The tab's icon, beside the page.
    pub icon: Option<&'a str>,
    /// What is seen until the program draws, in the light and in the dark.
    pub light: Paper,
    /// See [`light`](Self::light).
    pub dark: Paper,
    /// What tells this build from the last one, so a browser that kept a file
    /// of the last asks for it again.
    pub build: &'a str,
}

/// Two colours, `0xRRGGBB`.
#[derive(Clone, Copy, Debug)]
pub struct Paper {
    /// The program's own background.
    pub background: u32,
    /// The text of a message shown on it.
    pub ink: u32,
}

/// The `index.html` for `page`.
#[must_use]
pub fn index(page: Page<'_>) -> String {
    let mut head = String::new();
    if let Some(summary) = page.summary {
        let summary = escape(summary);
        let _ = writeln!(head, "<meta name=\"description\" content=\"{summary}\">");
    }
    // Without one a browser asks the host for `/favicon.ico`, and reports that
    // it is missing.
    let icon = page.icon.map_or("data:,".to_string(), |icon| {
        format!("{}?{}", escape(icon), page.build)
    });
    let _ = writeln!(head, "<link rel=\"icon\" href=\"{icon}\">");
    // One pass, so nothing in a title is taken for a place to fill.
    let mut out = String::with_capacity(INDEX.len() + head.len());
    let mut rest = INDEX;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let (name, tail) = after.split_once('}').unwrap_or((after, ""));
        match name {
            "title" => out.push_str(&escape(page.title)),
            "head" => out.push_str(&head),
            "light" | "dark" => {
                let paper = if name == "light" {
                    page.light
                } else {
                    page.dark
                };
                let _ = write!(
                    out,
                    "background: #{:06x}; color: #{:06x}",
                    paper.background, paper.ink
                );
            }
            "build" => out.push_str(page.build),
            // A rule of the style sheet, which is no place to fill, and may
            // hold one.
            _ => {
                out.push('{');
                rest = after;
                continue;
            }
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// `text` as HTML, in or out of an attribute.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_filled_in_and_escaped() {
        let html = index(Page {
            title: "Ink & <paper> {build}",
            summary: Some("a \"plan\""),
            icon: Some("icon.png"),
            light: Paper {
                background: 0x00F3_F1EC,
                ink: 0x0010_1114,
            },
            dark: Paper {
                background: 0x0010_1114,
                ink: 0x00F3_F1EC,
            },
            build: "abc123",
        });
        assert!(
            html.contains("<title>Ink &amp; &lt;paper&gt; {build}</title>"),
            "{html}"
        );
        assert!(html.contains("content=\"a &quot;plan&quot;\""), "{html}");
        assert!(html.contains("href=\"icon.png?abc123\""), "{html}");
        assert!(
            html.contains("hidden; background: #f3f1ec; color: #101114 }"),
            "{html}"
        );
        assert!(
            html.contains("{ html, body { background: #101114; color: #f3f1ec } }"),
            "{html}"
        );
        assert!(html.contains("canvas { display: block; width: 100%; height: 100%; outline: 0 }"));
        assert!(html.contains("data-byard=\"app.byweb?abc123\""), "{html}");
        assert!(html.ends_with("</html>\n"));
    }
}
