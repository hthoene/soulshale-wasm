//! Text a plugin wrote, for the console: without control characters and escape sequences, so it
//! can neither move the terminal's cursor nor look like lines of others.

/// Whether a character may not reach the console.
fn hidden(c: char) -> bool {
    // Controls, line and paragraph separators, and what turns the direction of text around.
    (c.is_control() && c != '\t')
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// One line without control characters; colour sequences (`ESC [ … m`) go as a whole.
pub fn line(text: &str) -> String {
    if !text.contains(hidden) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            while chars.next_if(|c| matches!(c, ' '..='?')).is_some() {}
            chars.next_if(|c| matches!(c, '@'..='~'));
        } else if c == '\n' {
            out.push(' ');
        } else if !hidden(c) {
            out.push(c);
        }
    }
    out
}

/// A text of several lines: each [`line`]d, all but the first indented, at most `max` bytes.
pub fn text(text: &str, max: usize) -> String {
    let short = cut(text, max);
    let mut out = String::with_capacity(short.len());
    for (i, l) in short.lines().enumerate() {
        if i > 0 {
            out.push('\n');
            if !l.starts_with([' ', '\t']) {
                out.push_str("    ");
            }
        }
        out.push_str(&line(l));
    }
    if short.len() < text.len() {
        out.push_str(" …");
    }
    out
}

/// The first `max` bytes at most, whole characters.
pub fn cut(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_gets_plain_lines() {
        assert_eq!(line("plain äöü 🙂\tx"), "plain äöü 🙂\tx");
        assert_eq!(line("\u{1b}[1;31mred\u{1b}[0m\u{7}\r"), "red");
        assert_eq!(line("\u{1b}]0;title\u{7}a\u{202e}b\u{9b}c"), "]0;titleabc");
        assert_eq!(text("a\nb\n    c", 100), "a\n    b\n    c");
        assert_eq!(text("äää", 3), "ä …");
    }
}
