//! A long value laid out to be read: JSON a member a line, which folds;
//! any other text its own lines. Laid out once, in one piece of text with
//! a few numbers a line, so a document of many megabytes costs about twice
//! itself; what a line's path or value is, is worked out when asked.

use std::collections::BTreeSet;
use std::ops::Range;

use crate::json::{self, Scalar, Step};

/// Spaces a level is set in by, and a line that goes on under its start.
pub const INDENT: usize = 2;
/// Matches found at most: nobody steps through more.
pub const FOUND_MOST: usize = 9_999;
/// What a tab is drawn as.
const TAB: &str = "    ";

/// A line, by its numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line {
    start: u32,
    end: u32,
    depth: u16,
    /// Bytes of its key as written, quotes included; 0 for none.
    key: u32,
    /// The line its value ends on: itself, but where it opens a container.
    ends: u32,
    /// The line of what it is in.
    within: Option<u32>,
}

/// A value laid out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    text: String,
    lines: Vec<Line>,
    json: bool,
}

/// Part of a line that is drawn on a row of its own: the whole of it,
/// where it fits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub line: u32,
    /// Bytes within the line.
    pub start: u32,
    pub end: u32,
}

/// Some text found in a line, by its bytes there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub line: u32,
    pub start: u32,
    pub end: u32,
}

const fn index(at: u32) -> usize {
    // Never less than 32 bits on what this runs on.
    at as usize
}

impl Document {
    /// `text` a member a line; `None` where it isn't JSON, or is more than
    /// numbers of a line can say.
    #[must_use]
    pub fn json(text: &str) -> Option<Self> {
        json::laid_out(text)
    }

    /// `text` as its own lines, tabs as spaces.
    #[must_use]
    pub fn plain(text: &str) -> Self {
        let mut document = Self::new(false);
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            // More than 4 GiB: what is here is what there is room for.
            if document.push(None, 0, &line.replace('\t', TAB)).is_none() {
                break;
            }
        }
        document
    }

    pub(crate) const fn new(json: bool) -> Self {
        Self {
            text: String::new(),
            lines: Vec::new(),
            json,
        }
    }

    /// Adds a line at `depth` within the line `within`.
    pub(crate) fn push(&mut self, key: Option<&str>, depth: usize, rest: &str) -> Option<u32> {
        let at = u32::try_from(self.lines.len()).ok()?;
        let start = u32::try_from(self.text.len()).ok()?;
        if let Some(key) = key {
            self.text.push_str(key);
            self.text.push_str(": ");
        }
        self.text.push_str(rest);
        self.lines.push(Line {
            start,
            end: u32::try_from(self.text.len()).ok()?,
            depth: u16::try_from(depth).ok()?,
            key: u32::try_from(key.map_or(0, str::len)).ok()?,
            ends: at,
            within: None,
        });
        Some(at)
    }

    /// Says what the line last added is in.
    pub(crate) fn put_within(&mut self, line: u32, within: u32) {
        if let Some(line) = self.lines.get_mut(index(line)) {
            line.within = Some(within);
        }
    }

    /// The line last added closes what `open` opened.
    pub(crate) fn close(&mut self, open: u32) -> Option<()> {
        let last = u32::try_from(self.lines.len().checked_sub(1)?).ok()?;
        self.lines.get_mut(index(open))?.ends = last;
        self.put_within(last, open);
        Some(())
    }

    /// Another follows the line last added.
    pub(crate) fn comma(&mut self) -> Option<()> {
        self.text.push(',');
        self.lines.last_mut()?.end = u32::try_from(self.text.len()).ok()?;
        Some(())
    }

    #[must_use]
    pub const fn is_json(&self) -> bool {
        self.json
    }

    /// How many lines it has.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.lines.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Its size as laid out, its indents counted.
    #[must_use]
    pub fn size(&self) -> usize {
        let indents: usize = self.lines.iter().map(|l| usize::from(l.depth)).sum();
        self.text.len() + indents * INDENT
    }

    /// What a line says, without its indent.
    #[must_use]
    pub fn line(&self, at: u32) -> &str {
        self.lines
            .get(index(at))
            .and_then(|line| self.text.get(index(line.start)..index(line.end)))
            .unwrap_or_default()
    }

    #[must_use]
    pub fn depth(&self, at: u32) -> usize {
        self.lines
            .get(index(at))
            .map_or(0, |line| usize::from(line.depth))
    }

    /// The line that closes what this one opens, if it opens anything.
    #[must_use]
    pub fn closes(&self, at: u32) -> Option<u32> {
        let ends = self.lines.get(index(at))?.ends;
        (ends != at).then_some(ends)
    }

    /// Bytes of a line that are its key as written, quotes included.
    #[must_use]
    pub fn key(&self, at: u32) -> usize {
        self.lines.get(index(at)).map_or(0, |line| index(line.key))
    }

    /// Whether it only closes what a line before opened.
    #[must_use]
    pub fn is_closing(&self, at: u32) -> bool {
        let within = self.lines.get(index(at)).and_then(|line| line.within);
        within.is_some_and(|open| self.closes(open) == Some(at))
    }

    /// The lines right within the one at `open`, first to last.
    fn members_of(&self, open: u32) -> impl Iterator<Item = u32> {
        let last = self.closes(open).unwrap_or(open);
        let next = move |at: u32| (at < last).then_some(at);
        std::iter::successors(next(open.saturating_add(1)), move |&at| {
            next(self.closes(at).unwrap_or(at).saturating_add(1))
        })
    }

    /// How many members or elements a line holds.
    #[must_use]
    pub fn members(&self, at: u32) -> usize {
        self.members_of(at).count()
    }

    /// The way to a line's value from the top; `None` for a line that only
    /// closes, and in text that isn't JSON.
    #[must_use]
    pub fn path(&self, at: u32) -> Option<Box<[Step]>> {
        if !self.json || self.is_closing(at) {
            return None;
        }
        let line = |at: u32| self.lines.get(index(at));
        line(at)?;
        let up = std::iter::successors(Some(at), |&at| line(at)?.within);
        let mut steps: Vec<Step> = up
            .filter_map(|at| {
                let here = line(at)?;
                let open = here.within?;
                Some(match here.key {
                    0 => Step::Index(self.members_of(open).take_while(|&m| m < at).count()),
                    key => Step::Key(json::text_of(self.line(at).get(..index(key))?)?),
                })
            })
            .collect();
        steps.reverse();
        Some(steps.into())
    }

    /// A line's value, where it holds no others.
    #[must_use]
    pub fn scalar(&self, at: u32) -> Option<Scalar> {
        if !self.json || self.closes(at).is_some() || self.is_closing(at) {
            return None;
        }
        let key = self.lines.get(index(at))?.key;
        let said = self.line(at);
        let value = if key == 0 {
            said
        } else {
            said.get(index(key)..)?.strip_prefix(": ")?
        };
        match json::read(value.strip_suffix(',').unwrap_or(value))? {
            json::Value::One(scalar) => Some(scalar),
            json::Value::List(_) | json::Value::Object(_) => None,
        }
    }

    /// The lines a line is somewhere within, nearest first: what has to be
    /// open for it to be seen.
    pub fn around(&self, at: u32) -> impl Iterator<Item = u32> {
        let within = |at: u32| self.lines.get(index(at)).and_then(|line| line.within);
        std::iter::successors(within(at), move |&at| within(at))
    }

    /// The rows it is drawn in, `width` characters wide, with what the
    /// lines `folded` open left out. A long line goes on in further rows,
    /// parted at a space where one is near; JSON's are set in by
    /// [`INDENT`] more.
    #[must_use]
    pub fn rows(&self, width: usize, folded: &BTreeSet<u32>) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.lines.len());
        let count = u32::try_from(self.lines.len()).unwrap_or(u32::MAX);
        let hang = if self.json { INDENT } else { 0 };
        let mut at = 0;
        while at < count {
            let indent = self.depth(at) * INDENT;
            // Set in however deep, it keeps half the width.
            let room = width.saturating_sub(indent).max(width / 2).max(8);
            let line = self.line(at);
            let mut start = 0;
            loop {
                let rest = line.get(start..).unwrap_or_default();
                let room = if start == 0 { room } else { room - hang };
                let end = start + parted(rest, room);
                rows.push(Row {
                    line: at,
                    start: u32::try_from(start).unwrap_or(u32::MAX),
                    end: u32::try_from(end).unwrap_or(u32::MAX),
                });
                if end >= line.len() {
                    break;
                }
                start = end;
            }
            at = match self.closes(at) {
                Some(last) if folded.contains(&at) => last,
                _ => at,
            }
            .saturating_add(1);
        }
        rows
    }

    /// What a row says.
    #[must_use]
    pub fn row(&self, row: &Row) -> &str {
        self.line(row.line)
            .get(index(row.start)..index(row.end))
            .unwrap_or_default()
    }

    /// Where `words` are, whatever their case, first to last; at most
    /// [`FOUND_MOST`].
    #[must_use]
    pub fn find(&self, words: &str) -> Vec<Hit> {
        let wanted: Vec<char> = words.chars().map(folded).collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        (0_u32..)
            .zip(&self.lines)
            .flat_map(|(at, _)| {
                found_in(self.line(at), &wanted).map(move |bytes| Hit {
                    line: at,
                    start: u32::try_from(bytes.start).unwrap_or(u32::MAX),
                    end: u32::try_from(bytes.end).unwrap_or(u32::MAX),
                })
            })
            .take(FOUND_MOST)
            .collect()
    }

    /// All of it as laid out, indents and all.
    #[must_use]
    pub fn written(&self) -> String {
        let mut out = String::with_capacity(self.size() + self.lines.len());
        for (at, line) in (0_u32..).zip(&self.lines) {
            if at > 0 {
                out.push('\n');
            }
            out.extend(std::iter::repeat_n(' ', usize::from(line.depth) * INDENT));
            out.push_str(self.line(at));
        }
        out
    }
}

/// A character as it is held against another: its case left out.
fn folded(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut lower = c.to_lowercase();
    // One that becomes several is only ever itself.
    lower.next().filter(|_| lower.next().is_none()).unwrap_or(c)
}

fn found_in<'a>(line: &'a str, wanted: &'a [char]) -> impl Iterator<Item = Range<usize>> + 'a {
    let mut from = 0;
    std::iter::from_fn(move || {
        let rest = line.get(from..)?;
        let found = rest.char_indices().find_map(|(at, _)| {
            let mut here = rest.get(at..)?.char_indices();
            let all = wanted
                .iter()
                .all(|w| here.next().is_some_and(|(_, c)| folded(c) == *w));
            all.then(|| from + at..from + at + here.offset())
        })?;
        from = found.end;
        Some(found)
    })
}

/// How many bytes of `text` go on a row `room` characters wide: at least
/// one character, and up to a space where one is in the row's last third.
fn parted(text: &str, room: usize) -> usize {
    let mut used = 0;
    let mut space = None;
    for (at, c) in text.char_indices() {
        // Characters of East Asian scripts, and emoji, are two wide.
        used += if u32::from(c) >= 0x1100 { 2 } else { 1 };
        if used > room && at > 0 {
            return space.unwrap_or(at);
        }
        if c == ' ' && used * 3 >= room * 2 {
            space = Some(at + 1);
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::{Document, Hit, Row};
    use crate::json::{Scalar, Step};
    use std::collections::BTreeSet;

    const DEVICE: &str = r#"{"device": {"os": "iÖS", "n": 2}, "tags": ["a", [], "b"], "e": {}}"#;

    fn shown(document: &Document, width: usize, folded: &[u32]) -> Vec<String> {
        let folded: BTreeSet<u32> = folded.iter().copied().collect();
        let rows = document.rows(width, &folded);
        rows.iter().map(|r| document.row(r).to_owned()).collect()
    }

    #[test]
    fn a_line_knows_its_path_and_value() {
        let document = Document::json(DEVICE).unwrap();
        let at = |says: &str| (0..11).find(|&at| document.line(at) == says).unwrap();
        let os = at(r#""os": "iÖS","#);
        assert_eq!(
            document.path(os).as_deref(),
            Some(&[Step::Key("device".into()), Step::Key("os".into())][..])
        );
        // Decoded, for filtering.
        assert_eq!(document.scalar(os), Some(Scalar::Text("iÖS".into())));
        let b = at(r#""b""#);
        assert_eq!(
            document.path(b).as_deref(),
            Some(&[Step::Key("tags".into()), Step::Index(2)][..])
        );
        assert_eq!(document.path(0).as_deref(), Some(&[][..]));
        assert_eq!((document.path(11), document.path(99)), (None, None));
        assert_eq!(document.scalar(at("[],")), None);
        assert_eq!(document.scalar(at(r#""device": {"#)), None);
        assert_eq!(document.around(b).collect::<Vec<_>>(), [5, 0]);
        assert_eq!((document.members(0), document.members(5)), (3, 3));
        assert_eq!(document.members(b), 0);
    }

    #[test]
    fn what_a_line_opens_folds() {
        let document = Document::json(DEVICE).unwrap();
        assert_eq!(document.closes(1), Some(4));
        assert_eq!(
            shown(&document, 80, &[1, 5]),
            ["{", r#""device": {"#, r#""tags": ["#, r#""e": {}"#, "}"]
        );
        assert_eq!(shown(&document, 80, &[0]), ["{"]);
    }

    #[test]
    fn a_long_line_goes_on_in_more_rows() {
        let document = Document::plain("one two three four\r\n\nabcdefghijklmnop\u{4e16}\u{754c}");
        assert_eq!(
            shown(&document, 12, &[]),
            [
                "one two ",
                "three four",
                "",
                "abcdefghijkl",
                "mnop\u{4e16}\u{754c}"
            ]
        );
        assert_eq!(
            document.rows(12, &BTreeSet::new())[1],
            Row {
                line: 0,
                start: 8,
                end: 18
            }
        );
        // However narrow, it ends, and every character is on some row.
        let all: String = shown(&document, 0, &[]).concat();
        assert_eq!(all, "one two three fourabcdefghijklmnop\u{4e16}\u{754c}");
        assert_eq!(Document::plain("").len(), 1);
        assert_eq!(Document::plain("a\tb").line(0), "a    b");
    }

    #[test]
    fn words_are_found_whatever_their_case() {
        let document = Document::plain("Ångström and ÅNGSTRÖM\naaa İ");
        let hits = document.find("ångström");
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[1],
            Hit {
                line: 0,
                start: 15,
                end: 25
            }
        );
        assert_eq!(document.find("aa").len(), 1, "never one over another");
        assert!(document.find("").is_empty() && document.find("zz").is_empty());
        assert_eq!(document.find("İ").len(), 1);
    }

    #[test]
    fn a_document_is_written_as_it_is_laid_out() {
        let document = Document::json(r#"{"a":[1,2]}"#).unwrap();
        let written = "{\n  \"a\": [\n    1,\n    2\n  ]\n}";
        assert_eq!(document.written(), written);
        // Without the ends of its lines.
        assert_eq!(document.size(), written.len() - 5);
    }
}
