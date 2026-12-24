//! Reads TOML files with errors that name the place and the reason, never the content: a file may
//! hold keys, logs get shared, and the errors of `toml` and `toml_edit` print the broken line.

use std::ops::Range;

/// Parses a TOML file.
///
/// # Errors
/// Invalid TOML: `line 3, column 11: <reason>`.
pub fn table(text: &str) -> Result<toml::Table, String> {
    text.parse()
        .map_err(|e: toml::de::Error| place(text, e.message(), e.span()))
}

/// `message`, a parser's reason, with the line and column (from 1) where `span` starts in `text`.
pub fn place(text: &str, message: &str, span: Option<Range<usize>>) -> String {
    let message = message.trim().replace('\n', ", ");
    let Some(before) = span.and_then(|s| text.get(..s.start)) else {
        return message;
    };
    let line = before.matches('\n').count() + 1;
    let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
    format!("line {line}, column {column}: {message}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_place_but_never_the_content() {
        for line in [
            "key = hunter2",
            "key = \"hunter2",
            "key = \"hunter2\" x",
            "hunter2",
            "a = \"hunter2\"",
        ] {
            let error = table(&format!("a = 1\n{line}\n")).expect_err(line);
            assert!(error.starts_with("line "), "{line}: {error}");
            assert!(!error.contains("hunter2"), "{line}: {error}");
        }
    }
}
