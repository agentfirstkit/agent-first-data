//! Replacing exact text in a file, held to a stated number of occurrences.
//!
//! An ordinary replacement that finds nothing changes nothing and reports
//! success. Here the caller says how many times the text occurs, and any other
//! number leaves the file alone.
//!
//! Any UTF-8 file is text, whatever its name. Nothing here knows about fields,
//! secrets or syntax: a value with a path belongs to
//! [`document`](crate::document).
//!
//! Matching is byte for byte, left to right, without overlap. There are no
//! patterns, and neither case, whitespace nor line endings are folded.

use crate::atomic_file::{AtomicWrite, replaceable_file};
use crate::file::FileError;
use crate::file::SymlinkPolicy;
use crate::open_file::read_capped_file;
use crate::{ErrorBuilder, json_error};
use std::path::{Path, PathBuf};

/// Where some text occurs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Matches {
    /// The line each occurrence starts on, counted from 1 by `\n`. A line with
    /// two occurrences is there twice.
    pub start_lines: Vec<usize>,
}

impl Matches {
    #[must_use]
    pub fn count(&self) -> usize {
        self.start_lines.len()
    }

    /// Hold the number of occurrences to `expected`.
    pub fn expect(&self, expected: usize) -> Result<(), TextError> {
        if self.count() == expected {
            Ok(())
        } else {
            Err(TextError::CountMismatch {
                expected,
                actual: self.count(),
            })
        }
    }
}

/// Find every occurrence of `text` in `content`.
pub fn find(content: &str, text: &str) -> Result<Matches, TextError> {
    if text.is_empty() {
        return Err(TextError::EmptySearch);
    }
    let mut line = 1;
    let mut counted = 0;
    let start_lines = content
        .match_indices(text)
        .map(|(start, _)| {
            line += content[counted..start].matches('\n').count();
            counted = start;
            line
        })
        .collect();
    Ok(Matches { start_lines })
}

/// A UTF-8 file open for reading and exact replacement.
///
/// Replacements are made in memory; [`save`](Self::save) installs them together
/// in one atomic write.
#[derive(Clone, Debug)]
pub struct TextFile {
    path: PathBuf,
    content: String,
    saved: String,
}

impl TextFile {
    /// Read `path`, following a symbolic link, up to `max_bytes`.
    pub fn open(path: impl AsRef<Path>, max_bytes: u64) -> Result<Self, TextError> {
        let path = path.as_ref();
        let content = read_capped_file(path, max_bytes, SymlinkPolicy::Follow)?;
        Ok(Self {
            path: path.to_path_buf(),
            saved: content.clone(),
            content,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The text with every replacement made so far.
    #[must_use]
    pub fn content(&self) -> &str {
        &self.content
    }

    #[must_use]
    pub fn into_content(self) -> String {
        self.content
    }

    /// Find every occurrence of `text`.
    pub fn find(&self, text: &str) -> Result<Matches, TextError> {
        find(&self.content, text)
    }

    /// Refuse a file that [`save`](Self::save) could not replace: a symbolic
    /// link, anything but a regular file and, on Unix, a hard-linked file.
    /// `save` checks this itself; ask first to avoid work that would be lost.
    pub fn ensure_replaceable(&self) -> Result<(), FileError> {
        replaceable_file(&self.path).map(|_| ())
    }

    /// Replace every occurrence of `old` with `new`, if there are exactly
    /// `expected`. Anything else changes nothing.
    pub fn replace(
        &mut self,
        old: &str,
        new: &str,
        expected: std::num::NonZeroUsize,
    ) -> Result<(), TextError> {
        self.find(old)?.expect(expected.get())?;
        self.content = self.content.replace(old, new);
        Ok(())
    }

    /// Install the replacements, keeping the file's permissions. Returns
    /// whether the file changed; text that ended up the same is not written.
    ///
    /// The last writer wins: the file is not compared with what was read.
    pub fn save(&mut self) -> Result<bool, FileError> {
        let metadata = replaceable_file(&self.path)?;
        if self.content == self.saved {
            return Ok(false);
        }
        AtomicWrite::new(self.content.as_bytes())
            .with_target_metadata(Some(metadata))
            .write(&self.path)?;
        self.saved.clone_from(&self.content);
        Ok(true)
    }
}

/// Why a text operation failed. No variant holds any of the text involved.
#[derive(Debug)]
pub enum TextError {
    /// The text to look for is empty, which would be found everywhere.
    EmptySearch,
    /// The text does not occur as often as stated. Nothing was changed.
    CountMismatch { expected: usize, actual: usize },
    /// The file could not be read or replaced.
    File(FileError),
}

impl TextError {
    /// The stable error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::EmptySearch => "text_empty_search",
            Self::CountMismatch { .. } => "text_count_mismatch",
            Self::File(error) => error.code(),
        }
    }
}

impl From<FileError> for TextError {
    fn from(error: FileError) -> Self {
        Self::File(error)
    }
}

impl std::fmt::Display for TextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptySearch => write!(f, "the text to find must not be empty"),
            Self::CountMismatch { expected, actual } => {
                let times = |count: usize| match count {
                    1 => "once".to_owned(),
                    count => format!("{count} times"),
                };
                let (actual, expected) = (times(*actual), times(*expected));
                write!(f, "the text occurs {actual}, and was expected {expected}")
            }
            Self::File(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for TextError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::File(error) => error.source(),
            _ => None,
        }
    }
}

/// The error event of a text failure; a file failure is that of the file.
impl From<&TextError> for ErrorBuilder {
    fn from(error: &TextError) -> Self {
        let builder = || json_error(error.code(), &error.to_string()).retryable(false);
        match error {
            TextError::EmptySearch => builder(),
            TextError::CountMismatch { expected, actual } => builder()
                .field("expected_count", (*expected).into())
                .field("actual_count", (*actual).into()),
            TextError::File(error) => error.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroUsize;

    fn lines(content: &str, text: &str) -> Vec<usize> {
        find(content, text).unwrap().start_lines
    }

    #[test]
    fn occurrences_are_literal_ordered_and_do_not_overlap() {
        assert_eq!(lines("aaa", "aa"), [1]);
        assert_eq!(lines("aaaa", "aa"), [1, 1]);
        assert_eq!(lines("x.y\nxzy\nx.y x.y\n", "x.y"), [1, 3, 3]);
        assert_eq!(lines("a\nb\na\nb\n", "a\nb"), [1, 3]);
        assert_eq!(lines("a\r\nb\r\n", "a\nb"), [] as [usize; 0]);
        assert_eq!(lines("", "a"), [] as [usize; 0]);
        assert!(matches!(find("a", ""), Err(TextError::EmptySearch)));
    }

    #[test]
    fn a_replacement_is_staged_until_saved_and_then_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "one two one").unwrap();
        let mut file = TextFile::open(&path, 1024).unwrap();
        let two = NonZeroUsize::new(2).unwrap();
        file.replace("one", r"$1 & \1 .*", two).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one two one");
        assert!(file.save().unwrap());
        assert!(!file.save().unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r"$1 & \1 .* two $1 & \1 .*"
        );
    }

    #[test]
    fn a_wrong_count_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "one one").unwrap();
        let mut file = TextFile::open(&path, 1024).unwrap();
        for expected in [1, 3] {
            let error = file
                .replace("one", "x", NonZeroUsize::new(expected).unwrap())
                .unwrap_err();
            assert!(
                matches!(&error, TextError::CountMismatch { expected: stated, actual: 2 } if *stated == expected),
                "{error}"
            );
        }
        assert_eq!(file.content(), "one one");
    }
}
