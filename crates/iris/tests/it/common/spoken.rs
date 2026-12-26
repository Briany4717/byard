//! What the programs the tests build have in common: messages of JSON after
//! their length, read and written as text.

use std::io::{BufRead, Write};

pub fn read(from: &mut impl BufRead) -> Option<String> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if from.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if let Some(n) = line.strip_prefix("Content-Length: ") {
            length = n.trim().parse().ok()?;
        }
        if line.trim().is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body).ok()?;
    String::from_utf8(body).ok()
}

pub fn write(body: &str) {
    let mut out = std::io::stdout().lock();
    let _ = write!(out, "Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = out.flush();
}

/// The text the first `name` of `message` has.
pub fn text_of<'a>(message: &'a str, name: &str) -> &'a str {
    let start = message.find(&format!(r#""{name}":""#));
    let rest = start.map_or("", |at| &message[at + name.len() + 4..]);
    rest.split('"').next().unwrap_or("")
}

pub fn number_of(message: &str, name: &str) -> Option<i64> {
    let at = message.find(&format!(r#""{name}":"#))? + name.len() + 3;
    let rest = &message[at..];
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    rest[..end].parse().ok()
}
