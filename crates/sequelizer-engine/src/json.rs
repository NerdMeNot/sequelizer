//! JSON read: laid out a member a line ([`Document`]) for looking at a
//! value, or as a tree. Reads text that came from a
//! database, so it never panics: anything that isn't JSON (or nests
//! deeper than [`DEPTH`]) gives `None`.

use std::fmt::Write as _;

use crate::document::Document;

/// The deepest nesting read; deeper documents are shown as text.
pub const DEPTH: usize = 64;

/// One step into a document: a member's key, or an element's place.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Step {
    Key(Box<str>),
    Index(usize),
}

/// A value that is no container, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scalar {
    Text(Box<str>),
    /// As written: `12.50` stays `12.50`.
    Number(Box<str>),
    Bool(bool),
    Null,
}

impl Scalar {
    /// The value as a database's JSON-to-text operator gives it: a string
    /// without its quotes, the rest as written. `None` for null.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(t) | Self::Number(t) => Some(t),
            Self::Bool(true) => Some("true"),
            Self::Bool(false) => Some("false"),
            Self::Null => None,
        }
    }
}

/// One line of a laid-out document, with all there is to know of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// How many levels in.
    pub depth: usize,
    /// What the line reads, without its indent: `"os": "iOS",`.
    pub text: String,
    /// The path to the value the line starts; `None` for a closing line.
    pub path: Option<Box<[Step]>>,
    /// The value, when it is no container.
    pub scalar: Option<Scalar>,
}

/// `text` a member a line, or `None` if it isn't JSON: for what a server
/// answers, read whole. A value to look at is a [`Document`].
#[must_use]
pub fn lines(text: &str) -> Option<Vec<Line>> {
    let laid = laid_out(text)?;
    let count = u32::try_from(laid.len()).ok()?;
    let line = |at| Line {
        depth: laid.depth(at),
        text: laid.line(at).to_owned(),
        path: laid.path(at),
        scalar: laid.scalar(at),
    };
    Some((0..count).map(line).collect())
}

/// `text` laid out a member a line, or `None` if it isn't JSON.
pub(crate) fn laid_out(text: &str) -> Option<Document> {
    let mut reader = Reader::new(text);
    reader.value(None, 0, None)?;
    reader.blank();
    (reader.at == reader.text.len()).then_some(reader.laid)
}

/// What a string says, as JSON writes it: its quotes and escapes undone.
pub(crate) fn text_of(raw: &str) -> Option<Box<str>> {
    Reader::new(raw).string().map(|(_, decoded)| decoded.into())
}

/// A document as a tree, for reading what a server answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    One(Scalar),
    List(Vec<Self>),
    Object(Vec<(Box<str>, Self)>),
}

impl Value {
    /// The member called `key`; the first, were there two.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(members) => members
                .iter()
                .find(|(name, _)| **name == *key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// Its elements; none where it is no list.
    #[must_use]
    pub fn list(&self) -> &[Self] {
        match self {
            Self::List(values) => values,
            _ => &[],
        }
    }

    /// As [`Scalar::text`]; `None` for null, and for what holds others.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::One(scalar) => scalar.text(),
            _ => None,
        }
    }
}

/// `text` as a tree, or `None` if it isn't JSON.
#[must_use]
pub fn read(text: &str) -> Option<Value> {
    let mut reader = Reader::new(text);
    let value = reader.tree(0)?;
    reader.blank();
    (reader.at == reader.text.len()).then_some(value)
}

/// `text` as JSON writes a string, quotes included.
#[must_use]
pub fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            // Writing to a `String` doesn't fail.
            c if u32::from(c) < 0x20 => write!(out, "\\u{:04x}", u32::from(c)).unwrap_or_default(),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Reader<'a> {
    text: &'a [u8],
    source: &'a str,
    at: usize,
    laid: Document,
}

impl<'a> Reader<'a> {
    const fn new(text: &'a str) -> Self {
        Self {
            text: text.as_bytes(),
            source: text,
            at: 0,
            laid: Document::new(true),
        }
    }

    fn tree(&mut self, depth: usize) -> Option<Value> {
        if depth > DEPTH {
            return None;
        }
        self.blank();
        let close = match self.peek()? {
            b'{' => b'}',
            b'[' => b']',
            b'"' => return Some(Value::One(Scalar::Text(self.string()?.1.into()))),
            b't' => return self.is("true").then_some(Value::One(Scalar::Bool(true))),
            b'f' => return self.is("false").then_some(Value::One(Scalar::Bool(false))),
            b'n' => return self.is("null").then_some(Value::One(Scalar::Null)),
            _ => return Some(Value::One(Scalar::Number(self.number()?.into()))),
        };
        self.at += 1;
        let (mut members, mut elements) = (Vec::new(), Vec::new());
        self.blank();
        if self.peek()? == close {
            self.at += 1;
        } else {
            loop {
                if close == b'}' {
                    self.blank();
                    let key = self.string()?.1.into();
                    self.eat(b':')?;
                    members.push((key, self.tree(depth + 1)?));
                } else {
                    elements.push(self.tree(depth + 1)?);
                }
                self.blank();
                let next = self.peek()?;
                self.at += 1;
                match next {
                    b',' => {}
                    next if next == close => break,
                    _ => return None,
                }
            }
        }
        Some(if close == b'}' {
            Value::Object(members)
        } else {
            Value::List(elements)
        })
    }

    /// Goes past `word`, if that is what is here.
    fn is(&mut self, word: &str) -> bool {
        let here = self
            .text
            .get(self.at..)
            .is_some_and(|rest| rest.starts_with(word.as_bytes()));
        if here {
            self.at += word.len();
        }
        here
    }

    /// A number as it is written.
    fn number(&mut self) -> Option<&'a str> {
        let from = self.at;
        while self
            .peek()
            .is_some_and(|b| matches!(b, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'))
        {
            self.at += 1;
        }
        let source = self.source;
        let raw = source.get(from..self.at)?;
        raw.parse::<f64>().ok()?;
        Some(raw)
    }

    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn blank(&mut self) {
        while self
            .peek()
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            self.at += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> Option<()> {
        self.blank();
        (self.peek()? == byte).then(|| self.at += 1)
    }

    /// A line of the laid-out document, in what `within` opened.
    fn line(
        &mut self,
        key: Option<&str>,
        depth: usize,
        within: Option<u32>,
        rest: &str,
    ) -> Option<u32> {
        let line = self.laid.push(key, depth, rest)?;
        if let Some(open) = within {
            self.laid.put_within(line, open);
        }
        Some(line)
    }

    /// Reads one value at `depth`, adding its lines. `key` is the member's
    /// key as written (quotes and escapes kept).
    fn value(&mut self, key: Option<&str>, depth: usize, within: Option<u32>) -> Option<()> {
        if depth > DEPTH {
            return None;
        }
        self.blank();
        let raw = match self.peek()? {
            b'{' => return self.container(key, depth, within, b'}'),
            b'[' => return self.container(key, depth, within, b']'),
            b'"' => self.string()?.0,
            b't' => self.is("true").then_some("true")?,
            b'f' => self.is("false").then_some("false")?,
            b'n' => self.is("null").then_some("null")?,
            _ => self.number()?,
        };
        self.line(key, depth, within, raw)?;
        Some(())
    }

    /// An object or an array: its opening line, its members a line each
    /// one level in, its closing line. Empty ones take one line.
    fn container(
        &mut self,
        key: Option<&str>,
        depth: usize,
        within: Option<u32>,
        close: u8,
    ) -> Option<()> {
        let object = close == b'}';
        self.at += 1;
        self.blank();
        if self.peek()? == close {
            self.at += 1;
            self.line(key, depth, within, if object { "{}" } else { "[]" })?;
            return Some(());
        }
        let open = self.line(key, depth, within, if object { "{" } else { "[" })?;
        loop {
            let key = if object {
                self.blank();
                let (raw, _) = self.string()?;
                self.eat(b':')?;
                Some(raw)
            } else {
                None
            };
            self.value(key, depth + 1, Some(open))?;
            self.blank();
            let next = self.peek()?;
            self.at += 1;
            match next {
                b',' => self.laid.comma()?,
                next if next == close => break,
                _ => return None,
            }
        }
        self.laid
            .push(None, depth, if object { "}" } else { "]" })?;
        self.laid.close(open)
    }

    /// A string: as written (quotes and escapes kept, borrowed from the
    /// source, not the reader) and decoded.
    fn string(&mut self) -> Option<(&'a str, String)> {
        let source = self.source;
        let from = self.at;
        (self.peek()? == b'"').then_some(())?;
        self.at += 1;
        let mut decoded = String::new();
        loop {
            let rest = self.source.get(self.at..)?;
            let c = rest.chars().next()?;
            self.at += c.len_utf8();
            match c {
                '"' => break,
                '\\' => {
                    let escape = self.peek()?;
                    self.at += 1;
                    decoded.push(match escape {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.unicode()?,
                        _ => return None,
                    });
                }
                c if u32::from(c) < 0x20 => return None,
                c => decoded.push(c),
            }
        }
        Some((source.get(from..self.at)?, decoded))
    }

    /// The character after `\u`, joining a surrogate pair.
    fn unicode(&mut self) -> Option<char> {
        let high = self.hex4()?;
        if (0xD800..0xDC00).contains(&high) {
            (self.text.get(self.at..self.at + 2)? == b"\\u").then_some(())?;
            self.at += 2;
            let low = self.hex4()?;
            if !(0xDC00..0xE000).contains(&low) {
                return None;
            }
            return char::from_u32(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00));
        }
        char::from_u32(high)
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.source.get(self.at..self.at + 4)?;
        let value = u32::from_str_radix(digits, 16).ok()?;
        self.at += 4;
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::{DEPTH, laid_out, quoted, read};

    fn shown(text: &str) -> Vec<String> {
        let written = laid_out(text).unwrap().written();
        written.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_document_is_laid_out_a_member_a_line() {
        let text = r#"{"utm_source": "newsletter", "coupon": null, "gift": false,
                       "device": {"os": "iOS", "app": "8.14.0"}, "tags": [1, 2.5], "e": {}}"#;
        assert_eq!(
            shown(text),
            [
                "{",
                r#"  "utm_source": "newsletter","#,
                r#"  "coupon": null,"#,
                r#"  "gift": false,"#,
                r#"  "device": {"#,
                r#"    "os": "iOS","#,
                r#"    "app": "8.14.0""#,
                "  },",
                r#"  "tags": ["#,
                "    1,",
                "    2.5",
                "  ],",
                r#"  "e": {}"#,
                "}",
            ]
        );
    }

    #[test]
    fn what_isnt_json_is_refused_never_a_panic() {
        for bad in [
            "",
            "{",
            r#"{"a" 1}"#,
            r#"{"a": 1,}"#,
            "[1 2]",
            "tru",
            r#""\x""#,
            r#""\ud800""#,
            r#""\u12""#,
            "1 2",
            "{\"a\": \"\u{1}\"}",
            "--1",
        ] {
            assert_eq!(laid_out(bad), None, "{bad:?}");
        }
        let deep = format!("{}{}", "[".repeat(DEPTH + 2), "]".repeat(DEPTH + 2));
        assert_eq!(laid_out(&deep), None, "too deep to lay out");
        let fine = format!("{}{}", "[".repeat(DEPTH), "]".repeat(DEPTH));
        assert!(laid_out(&fine).is_some());
        assert_eq!(shown(r#""😀 😀""#), [r#""😀 😀""#]);
    }

    #[test]
    fn a_document_is_read_as_a_tree() {
        let row =
            read(r#"{"type": "row", "row": [{"value": "9\u00e9"}, 1e2, null, {}, []]}"#).unwrap();
        assert_eq!(row.get("type").unwrap().text(), Some("row"));
        let values = row.get("row").unwrap().list();
        assert_eq!(values[0].get("value").unwrap().text(), Some("9é"));
        assert_eq!((values[1].text(), values[2].text()), (Some("1e2"), None));
        assert!(values[3].list().is_empty() && values[3].get("a").is_none());
        for bad in [
            "",
            "{",
            "[1,]",
            "{\"a\"}",
            "tru",
            "[1] 2",
            "{\"a\": 1",
            "\"open",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
        assert_eq!(read(&"[".repeat(DEPTH + 2)), None);
        let text = "it's \"quoted\" \\ \n\t\u{1} é";
        assert_eq!(read(&quoted(text)).unwrap().text(), Some(text));
    }
}
