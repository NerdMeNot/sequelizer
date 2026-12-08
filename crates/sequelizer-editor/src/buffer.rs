//! The text and where its lines start.
//!
//! SQL scripts are kilobytes, rarely a few megabytes, so the text is one
//! `String` with an index of line starts: reading a line is a slice, and an
//! edit shifts the index after it. No rope.

use std::ops::Range;

/// Which line ending the file had, so it can be written back the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

/// Which lines one edit touched, in the buffer as it was just before it:
/// lines `start..start + removed` became `start..start + inserted`.
/// Views use it to re-lex and re-shape only what changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinesChanged {
    pub start: usize,
    pub removed: usize,
    pub inserted: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Buffer {
    text: String,
    /// Byte offset of each line's first character; always starts with 0.
    line_starts: Vec<usize>,
    line_ending: LineEnding,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new("")
    }
}

impl Buffer {
    /// A buffer holding `text`. Line endings become `\n` inside; the one the
    /// file used is remembered for [`Buffer::to_file_text`].
    #[must_use]
    pub fn new(text: &str) -> Self {
        let line_ending = if text.contains("\r\n") {
            LineEnding::CrLf
        } else {
            LineEnding::Lf
        };
        // Owned: the buffer keeps its text, normalised to `\n`.
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let line_starts = line_starts(&text);
        Self {
            text,
            line_starts,
            line_ending,
        }
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text with the file's own line endings.
    #[must_use]
    pub fn to_file_text(&self) -> String {
        match self.line_ending {
            LineEnding::Lf => self.text.clone(),
            LineEnding::CrLf => self.text.replace('\n', "\r\n"),
        }
    }

    #[must_use]
    pub const fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.text.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// At least 1: an empty buffer has one empty line.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Where `line` starts; past the last line, the end of the text.
    #[must_use]
    pub fn line_start(&self, line: usize) -> usize {
        self.line_starts
            .get(line)
            .copied()
            .unwrap_or(self.text.len())
    }

    /// Where `line` ends, before its `\n`.
    #[must_use]
    pub fn line_end(&self, line: usize) -> usize {
        self.line_starts
            .get(line + 1)
            .map_or(self.text.len(), |next| next.saturating_sub(1))
    }

    #[must_use]
    pub fn line_range(&self, line: usize) -> Range<usize> {
        self.line_start(line)..self.line_end(line)
    }

    /// The text of `line`, without its `\n`.
    #[must_use]
    pub fn line(&self, line: usize) -> &str {
        self.slice(self.line_range(line))
    }

    /// The line `offset` is on.
    #[must_use]
    pub fn line_of(&self, offset: usize) -> usize {
        self.line_starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1)
    }

    /// `offset` as (line, byte column).
    #[must_use]
    pub fn point(&self, offset: usize) -> (usize, usize) {
        let offset = self.clamp(offset);
        let line = self.line_of(offset);
        (line, offset - self.line_start(line))
    }

    /// The text in `range`, clamped to the buffer and to character boundaries.
    #[must_use]
    pub fn slice(&self, range: Range<usize>) -> &str {
        let start = self.clamp(range.start);
        let end = self.clamp(range.end).max(start);
        self.text.get(start..end).unwrap_or("")
    }

    /// `offset` moved back onto a character boundary inside the text.
    #[must_use]
    pub fn clamp(&self, offset: usize) -> usize {
        let offset = offset.min(self.text.len());
        (0..=offset)
            .rev()
            .find(|&o| self.text.is_char_boundary(o))
            .unwrap_or(0)
    }

    /// The character starting at `offset`.
    #[must_use]
    pub fn char_at(&self, offset: usize) -> Option<char> {
        self.text.get(offset..).and_then(|rest| rest.chars().next())
    }

    /// The character ending at `offset`.
    #[must_use]
    pub fn char_before(&self, offset: usize) -> Option<char> {
        self.text
            .get(..offset)
            .and_then(|head| head.chars().next_back())
    }

    /// Replaces `range` (clamped) with `text` and keeps the line index right.
    pub(crate) fn replace(&mut self, range: Range<usize>, text: &str) -> LinesChanged {
        let start = self.clamp(range.start);
        let end = self.clamp(range.end).max(start);
        let first = self.line_of(start);
        let last = self.line_of(end);
        let new_starts = text
            .match_indices('\n')
            .map(|(i, _)| start + i + 1)
            .collect::<Vec<_>>();
        let inserted = new_starts.len();
        self.text.replace_range(start..end, text);
        // Lines after the edit move by the change in length.
        let shift = |old: usize| old - end + start + text.len();
        let after = self
            .line_starts
            .get(last + 1..)
            .unwrap_or(&[])
            .iter()
            .map(|&s| shift(s))
            .collect::<Vec<_>>();
        self.line_starts.truncate(first + 1);
        self.line_starts.extend(new_starts);
        self.line_starts.extend(after);
        LinesChanged {
            start: first,
            removed: last - first + 1,
            inserted: inserted + 1,
        }
    }

    /// A byte offset as a UTF-16 offset, which macOS text input uses.
    #[must_use]
    pub fn to_utf16(&self, offset: usize) -> usize {
        self.slice(0..offset).encode_utf16().count()
    }

    /// A UTF-16 offset as a byte offset, clamped to the text.
    #[must_use]
    pub fn from_utf16(&self, utf16: usize) -> usize {
        let mut units = 0;
        for (offset, c) in self.text.char_indices() {
            if units >= utf16 {
                return offset;
            }
            units += c.len_utf16();
        }
        self.text.len()
    }
}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_the_line_index_right() {
        let mut b = Buffer::new("select 1\nfrom t\nwhere x");
        let changed = b.replace(9..13, "join u\non true\nfrom");
        assert_eq!(b.text(), "select 1\njoin u\non true\nfrom t\nwhere x");
        assert_eq!(
            changed,
            LinesChanged {
                start: 1,
                removed: 1,
                inserted: 3
            }
        );
        assert_eq!(b.line_starts, line_starts(b.text()));
        b.replace(0..b.len(), "");
        assert_eq!(b.line_starts, vec![0]);
        assert_eq!(b.line_count(), 1);
    }

    #[test]
    fn crlf_is_read_and_written_back() {
        let b = Buffer::new("a\r\nb\r\n");
        assert_eq!(b.text(), "a\nb\n");
        assert_eq!(b.line_count(), 3);
        assert_eq!(b.to_file_text(), "a\r\nb\r\n");
    }
}
