//! A JSON document laid out a member a line, each line knowing the path
//! to its value, for the grid's JSON viewer: "Copy path" and "Filter by
//! this value" start from the line clicked. Reads text that came from a
//! database, so it never panics: anything that isn't JSON (or nests
//! deeper than [`DEPTH`]) gives `None`.

use std::fmt::Write as _;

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

/// One line of the laid-out document.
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

/// `text` laid out a member a line, or `None` if it isn't JSON.
#[must_use]
pub fn lines(text: &str) -> Option<Vec<Line>> {
    let mut reader = Reader::new(text);
    reader.value(None, 0)?;
    reader.blank();
    (reader.at == reader.text.len()).then_some(reader.lines)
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
    lines: Vec<Line>,
    path: Vec<Step>,
}

impl<'a> Reader<'a> {
    const fn new(text: &'a str) -> Self {
        Self {
            text: text.as_bytes(),
            source: text,
            at: 0,
            lines: Vec::new(),
            path: Vec::new(),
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

    /// The line a value starts, with its key when it is a member's.
    fn start(&self, key: Option<&str>, depth: usize, rest: &str) -> Line {
        let text = match key {
            Some(key) => format!("{key}: {rest}"),
            None => rest.to_owned(),
        };
        Line {
            depth,
            text,
            path: Some(self.path.clone().into_boxed_slice()),
            scalar: None,
        }
    }

    /// Reads one value at `depth`, adding its lines. `key` is the member's
    /// key as written (quotes and escapes kept), for display.
    fn value(&mut self, key: Option<&str>, depth: usize) -> Option<()> {
        if depth > DEPTH {
            return None;
        }
        self.blank();
        match self.peek()? {
            b'{' => self.container(key, depth, b'}'),
            b'[' => self.container(key, depth, b']'),
            b'"' => {
                let (raw, decoded) = self.string()?;
                let mut line = self.start(key, depth, raw);
                line.scalar = Some(Scalar::Text(decoded.into()));
                self.lines.push(line);
                Some(())
            }
            b't' => self.word("true", Scalar::Bool(true), key, depth),
            b'f' => self.word("false", Scalar::Bool(false), key, depth),
            b'n' => self.word("null", Scalar::Null, key, depth),
            b'-' | b'0'..=b'9' => {
                let raw = self.number()?;
                let mut line = self.start(key, depth, raw);
                line.scalar = Some(Scalar::Number(raw.into()));
                self.lines.push(line);
                Some(())
            }
            _ => None,
        }
    }

    fn word(&mut self, word: &str, scalar: Scalar, key: Option<&str>, depth: usize) -> Option<()> {
        self.is(word).then_some(())?;
        let mut line = self.start(key, depth, word);
        line.scalar = Some(scalar);
        self.lines.push(line);
        Some(())
    }

    /// An object or an array: its opening line, its members a line each
    /// one level in, its closing line. Empty ones take one line.
    fn container(&mut self, key: Option<&str>, depth: usize, close: u8) -> Option<()> {
        let object = close == b'}';
        self.at += 1;
        self.blank();
        if self.peek()? == close {
            self.at += 1;
            let empty = if object { "{}" } else { "[]" };
            self.lines.push(self.start(key, depth, empty));
            return Some(());
        }
        let open = if object { "{" } else { "[" };
        self.lines.push(self.start(key, depth, open));
        let mut index = 0;
        loop {
            if object {
                self.blank();
                let (raw, decoded) = self.string()?;
                self.eat(b':')?;
                self.path.push(Step::Key(decoded.into()));
                self.value(Some(raw), depth + 1)?;
            } else {
                self.path.push(Step::Index(index));
                self.value(None, depth + 1)?;
            }
            self.path.pop();
            index += 1;
            self.blank();
            match self.peek()? {
                b',' => {
                    self.at += 1;
                    self.lines.last_mut()?.text.push(',');
                }
                b if b == close => {
                    self.at += 1;
                    break;
                }
                _ => return None,
            }
        }
        self.lines.push(Line {
            depth,
            text: if object { "}" } else { "]" }.to_owned(),
            path: None,
            scalar: None,
        });
        Some(())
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
    use super::{DEPTH, Scalar, Step, lines, quoted, read};

    fn shown(text: &str) -> Vec<String> {
        lines(text)
            .unwrap()
            .iter()
            .map(|l| format!("{}{}", "  ".repeat(l.depth), l.text))
            .collect()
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
    fn each_line_knows_the_path_to_its_value() {
        let laid = lines(r#"{"device": {"os": "iÖS"}, "tags": ["a", "b"]}"#).unwrap();
        let os = laid.iter().find(|l| l.text.starts_with(r#""os""#)).unwrap();
        assert_eq!(
            os.path.as_deref(),
            Some(&[Step::Key("device".into()), Step::Key("os".into())][..])
        );
        // Decoded for filtering; as written for display.
        assert_eq!(os.scalar, Some(Scalar::Text("iÖS".into())));
        assert_eq!(os.text, r#""os": "iÖS""#);
        let b = laid.iter().find(|l| l.text == r#""b""#).unwrap();
        assert_eq!(
            b.path.as_deref(),
            Some(&[Step::Key("tags".into()), Step::Index(1)][..])
        );
        assert_eq!(laid.last().unwrap().path, None, "a closing line");
        assert_eq!(Scalar::Bool(true).text(), Some("true"));
        assert_eq!(Scalar::Null.text(), None);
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
            assert_eq!(lines(bad), None, "{bad:?}");
        }
        let deep = format!("{}{}", "[".repeat(DEPTH + 2), "]".repeat(DEPTH + 2));
        assert_eq!(lines(&deep), None, "too deep to lay out");
        let fine = format!("{}{}", "[".repeat(DEPTH), "]".repeat(DEPTH));
        assert!(lines(&fine).is_some());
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
