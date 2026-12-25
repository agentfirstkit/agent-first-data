//! What a parser says about a source it rejects, without the source.

use crate::secret::SecretString;

/// A source its format's parser rejected.
///
/// `Display` and `Debug` show the format, the position and afdata's own words.
/// A parser's own text usually echoes the offending line, which may hold a
/// secret, so it is in [`parser_text`](Self::parser_text) and printed by
/// nothing.
#[derive(Debug, Clone)]
pub struct ParseError {
    /// The format the source was read as, such as `TOML`.
    pub format: &'static str,
    /// The line it stopped at, counted from 1, when known.
    pub line: Option<usize>,
    /// The column on that line, counted from 1 in bytes or characters as the
    /// parser counts, when known.
    pub column: Option<usize>,
    /// What is wrong, in words that quote nothing from the source.
    pub reason: Option<String>,
    /// The format the source is in instead, when its opening bytes say so.
    pub detected_format: Option<super::Format>,
    /// The parser's own text, which can quote the source.
    pub parser_text: Option<SecretString>,
}

impl ParseError {
    /// A rejection in afdata's own words.
    pub(crate) fn stated(format: &'static str, reason: impl Into<String>) -> Self {
        Self {
            format,
            line: None,
            column: None,
            reason: Some(reason.into()),
            detected_format: None,
            parser_text: None,
        }
    }

    #[cfg(any(
        feature = "toml",
        feature = "yaml",
        feature = "dotenv",
        feature = "plist"
    ))]
    pub(crate) fn at_line(mut self, line: usize) -> Self {
        self.line = Some(line);
        self
    }

    pub(crate) fn at(mut self, line: usize, column: usize) -> Self {
        self.line = Some(line);
        self.column = Some(column);
        self
    }

    /// A rejection by a parser whose text opens with its position.
    #[cfg(any(feature = "toml", feature = "yaml"))]
    pub(crate) fn from_parser(format: &'static str, error: &dyn std::fmt::Display) -> Self {
        let text = error.to_string();
        let position = position(&text);
        Self {
            format,
            line: position.map(|(line, _)| line),
            column: position.and_then(|(_, column)| column),
            reason: None,
            detected_format: None,
            parser_text: Some(SecretString::new(text)),
        }
    }

    /// A rejection by the JSON parser. What it says of the grammar is a fixed
    /// phrase; what it says of the data may not be.
    pub(crate) fn from_json(error: &serde_json::Error) -> Self {
        let text = error.to_string();
        let phrase = text.split(" at line ").next().unwrap_or_default();
        Self {
            format: "JSON",
            line: (error.line() > 0).then_some(error.line()),
            column: (error.column() > 0).then_some(error.column()),
            reason: (!error.is_data()).then(|| phrase.to_string()),
            detected_format: None,
            parser_text: Some(SecretString::new(text)),
        }
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "failed to parse {}", self.format)?;
        if let Some(line) = self.line {
            write!(f, " at line {line}")?;
            if let Some(column) = self.column {
                write!(f, " column {column}")?;
            }
        }
        match &self.reason {
            Some(reason) => write!(f, ": {reason}"),
            None => Ok(()),
        }
    }
}

/// The position a parser's text opens with, on its first line:
///
/// ```text
/// TOML parse error at line 2, column 5
///   |
/// 2 | note = "see at line 999 for details" bad
/// ```
///
/// The echoed source comes below, so nothing after the first line is looked at.
#[cfg(any(feature = "toml", feature = "yaml"))]
fn position(text: &str) -> Option<(usize, Option<usize>)> {
    let head = text.split('\n').next()?;
    let rest = match head.split_once(" at line ") {
        Some((_, rest)) => rest,
        None => head.strip_prefix("line ")?,
    };
    let column = rest
        .split_once("column ")
        .and_then(|(_, tail)| leading_number(tail));
    Some((leading_number(rest)?, column))
}

#[cfg(any(feature = "toml", feature = "yaml"))]
fn leading_number(text: &str) -> Option<usize> {
    let end = text.bytes().take_while(u8::is_ascii_digit).count();
    text[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(feature = "toml", feature = "yaml"))]
    #[test]
    fn the_position_is_read_from_the_first_line_and_never_from_the_echo() {
        let error = ParseError::from_parser(
            "TOML",
            &"TOML parse error at line 5, column 12\n  |\n\
              5 | note = \"see at line 999 for TOPSECRET\" bad\n  |     ^",
        );
        assert_eq!((error.line, error.column), (Some(5), Some(12)));
        assert_eq!(
            error.to_string(),
            "failed to parse TOML at line 5 column 12"
        );
        assert!(!format!("{error:?}").contains("TOPSECRET"));
        assert!(
            error
                .parser_text
                .unwrap()
                .expose_secret()
                .contains("TOPSECRET")
        );

        let error = ParseError::from_parser("YAML", &"boom at line 3");
        assert_eq!((error.line, error.column), (Some(3), None));
        let error = ParseError::from_parser("YAML", &"TOPSECRET is not a value");
        assert_eq!((error.line, error.column), (None, None));
        assert_eq!(error.to_string(), "failed to parse YAML");
    }

    #[test]
    fn the_json_parser_is_quoted_on_the_grammar_only() {
        let grammar = serde_json::from_str::<serde_json::Value>("{\"a\":}").unwrap_err();
        assert_eq!(
            ParseError::from_json(&grammar).to_string(),
            "failed to parse JSON at line 1 column 6: expected value"
        );
        let data = serde_json::from_str::<u16>("\"TOPSECRET\"").unwrap_err();
        let error = ParseError::from_json(&data);
        assert!(!format!("{error} {error:?}").contains("TOPSECRET"));
    }
}
