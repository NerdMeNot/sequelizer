//! Rows written out as text for other programs: CSV, tab-separated,
//! JSON lines, a Markdown table. Values come as the server wrote them
//! (`None` is NULL); each column says what kind of value it holds, so
//! JSON can write numbers, booleans and JSON as themselves.
//!
//! A writer appends to a `String` row by row, so an export of many pages
//! never holds more than the page being written.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// What a column's values are, for formats that tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// Written bare in JSON when the text is a JSON number.
    Number,
    /// `t`/`f` or `true`/`false`, written as JSON booleans.
    Bool,
    /// Already JSON: written as itself in JSON lines.
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Comma-separated, RFC 4180: a header row, fields quoted when they
    /// need it, NULL empty and an empty string `""`.
    Csv,
    /// Tab-separated, as spreadsheets paste it: NULL and empty alike.
    Tsv,
    /// One JSON object a line, by column name.
    JsonLines,
    /// A GitHub-flavoured Markdown table.
    Markdown,
}

impl Format {
    pub const ALL: [Self; 4] = [Self::Csv, Self::Tsv, Self::JsonLines, Self::Markdown];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
            Self::JsonLines => "JSON lines",
            Self::Markdown => "Markdown",
        }
    }

    /// The file name's ending, without the dot.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Tsv => "tsv",
            Self::JsonLines => "jsonl",
            Self::Markdown => "md",
        }
    }
}

/// Writes rows of these columns in one format.
#[derive(Debug, Clone, Copy)]
pub struct Writer<'a> {
    pub format: Format,
    /// Each column's name and kind, in order.
    pub columns: &'a [(&'a str, Kind)],
}

/// A CSV field: quoted when it holds a comma, quote or line break, or
/// starts or ends with a space; an empty string quoted, to tell it from
/// NULL.
fn csv_field(value: Option<&str>, out: &mut String) {
    let Some(value) = value else {
        return;
    };
    let quote = value.is_empty()
        || value.contains([',', '"', '\n', '\r'])
        || value.starts_with(' ')
        || value.ends_with(' ');
    if quote {
        out.push('"');
        out.push_str(&value.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(value);
    }
}

/// A tab-separated field, as spreadsheets read it.
fn tsv_field(value: Option<&str>, out: &mut String) {
    let value = value.unwrap_or_default();
    if value.contains(['\t', '\n', '\r', '"']) {
        out.push('"');
        out.push_str(&value.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(value);
    }
}

/// `names` with no two alike, for JSON, where of two values under one name
/// only the last is read: a second `id` is `id_2`.
#[must_use]
pub fn names_apart<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<Cow<'a, str>> {
    let names: Vec<&str> = names.into_iter().collect();
    let theirs: HashSet<&str> = names.iter().copied().collect();
    let mut seen: HashMap<&str, usize> = HashMap::with_capacity(names.len());
    let mut made: HashSet<String> = HashSet::new();
    names
        .into_iter()
        .map(|name| {
            let nth = seen.entry(name).or_insert(0);
            *nth += 1;
            if *nth == 1 {
                return Cow::Borrowed(name);
            }
            loop {
                let apart = format!("{name}_{nth}");
                // Both the caller and the names given out keep it.
                if !theirs.contains(&*apart) && made.insert(apart.clone()) {
                    return Cow::Owned(apart);
                }
                *nth += 1;
            }
        })
        .collect()
}

/// A JSON string literal.
fn json_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                let n = u32::from(c);
                out.push_str("\\u00");
                for digit in [n >> 4, n & 0xF] {
                    out.extend(
                        usize::try_from(digit)
                            .ok()
                            .and_then(|d| HEX.get(d))
                            .map(|b| char::from(*b)),
                    );
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Whether `text` is a JSON number as written: `-0.5`, `12`, `1e9`.
fn json_number(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = digits
        .split_once(['e', 'E'])
        .map_or((digits, None), |(m, e)| (m, Some(e)));
    let (whole, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, None), |(w, f)| (w, Some(f)));
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    all_digits(whole)
        && (whole == "0" || !whole.starts_with('0'))
        && fraction.is_none_or(all_digits)
        && exponent.is_none_or(|e| all_digits(e.strip_prefix(['-', '+']).unwrap_or(e)))
}

/// A value as JSON, by its column's kind; text when it isn't what the
/// kind expects.
fn json_value(value: Option<&str>, kind: Kind, out: &mut String) {
    match (value, kind) {
        (None, _) => out.push_str("null"),
        (Some(text), Kind::Number) if json_number(text) => out.push_str(text),
        (Some("t" | "true"), Kind::Bool) => out.push_str("true"),
        (Some("f" | "false"), Kind::Bool) => out.push_str("false"),
        (Some(text), Kind::Json) => out.push_str(text),
        (Some(text), _) => json_string(text, out),
    }
}

/// A Markdown cell: pipes escaped, line breaks as `<br>`.
fn markdown_cell(value: Option<&str>, out: &mut String) {
    match value {
        None => out.push_str("NULL"),
        Some(text) => out.push_str(
            &text
                .replace('|', "\\|")
                .replace("\r\n", "<br>")
                .replace('\n', "<br>"),
        ),
    }
}

impl Writer<'_> {
    /// What comes before the rows: the column names, where the format
    /// has a header.
    pub fn header(&self, out: &mut String) {
        let names = self.columns.iter().map(|(name, _)| Some(*name));
        match self.format {
            Format::Csv => self.line(names, csv_field, ",", out),
            Format::Tsv => self.line(names, tsv_field, "\t", out),
            Format::JsonLines => {}
            Format::Markdown => {
                out.push_str("| ");
                self.line(names, markdown_cell, " | ", out);
                out.pop();
                out.push_str(" |\n|");
                for _ in self.columns {
                    out.push_str(" --- |");
                }
                out.push('\n');
            }
        }
    }

    /// One row, ending its line.
    pub fn row(&self, values: &[Option<&str>], out: &mut String) {
        let values = values.iter().copied();
        match self.format {
            Format::Csv => self.line(values, csv_field, ",", out),
            Format::Tsv => self.line(values, tsv_field, "\t", out),
            Format::JsonLines => {
                out.push('{');
                for (i, ((name, kind), value)) in self.columns.iter().zip(values).enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    json_string(name, out);
                    out.push_str(": ");
                    json_value(value, *kind, out);
                }
                out.push_str("}\n");
            }
            Format::Markdown => {
                out.push_str("| ");
                self.line(values, markdown_cell, " | ", out);
                out.pop();
                out.push_str(" |\n");
            }
        }
    }

    fn line<'v>(
        &self,
        values: impl Iterator<Item = Option<&'v str>>,
        field: fn(Option<&str>, &mut String),
        between: &str,
        out: &mut String,
    ) {
        for (i, value) in values.take(self.columns.len()).enumerate() {
            if i > 0 {
                out.push_str(between);
            }
            field(value, out);
        }
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::{Format, Kind, Writer};

    const COLUMNS: [(&str, Kind); 4] = [
        ("id", Kind::Number),
        ("note", Kind::Text),
        ("paid", Kind::Bool),
        ("meta", Kind::Json),
    ];

    fn written(format: Format) -> String {
        let writer = Writer {
            format,
            columns: &COLUMNS,
        };
        let mut out = String::new();
        writer.header(&mut out);
        writer.row(
            &[Some("1"), Some("a, \"b\""), Some("t"), Some("{\"k\": 1}")],
            &mut out,
        );
        writer.row(&[Some("007"), None, Some("f"), None], &mut out);
        writer.row(&[Some("2"), Some(""), None, Some("[]")], &mut out);
        writer.row(&[Some("3"), Some("x|y\nz"), Some("?"), Some("1")], &mut out);
        writer.row(&[Some("4"), Some("\u{1}"), None, None], &mut out);
        out
    }

    #[test]
    fn csv_quotes_what_needs_it_and_tells_empty_from_null() {
        assert_eq!(
            written(Format::Csv),
            "id,note,paid,meta\n\
             1,\"a, \"\"b\"\"\",t,\"{\"\"k\"\": 1}\"\n\
             007,,f,\n\
             2,\"\",,[]\n\
             3,\"x|y\nz\",?,1\n\
             4,\u{1},,\n"
        );
    }

    #[test]
    fn tsv_pastes_into_a_spreadsheet() {
        assert_eq!(
            written(Format::Tsv),
            "id\tnote\tpaid\tmeta\n\
             1\t\"a, \"\"b\"\"\"\tt\t\"{\"\"k\"\": 1}\"\n\
             007\t\tf\t\n\
             2\t\t\t[]\n\
             3\t\"x|y\nz\"\t?\t1\n\
             4\t\u{1}\t\t\n"
        );
    }

    #[test]
    fn json_lines_write_each_value_as_its_kind() {
        assert_eq!(
            written(Format::JsonLines),
            "{\"id\": 1, \"note\": \"a, \\\"b\\\"\", \"paid\": true, \"meta\": {\"k\": 1}}\n\
             {\"id\": \"007\", \"note\": null, \"paid\": false, \"meta\": null}\n\
             {\"id\": 2, \"note\": \"\", \"paid\": null, \"meta\": []}\n\
             {\"id\": 3, \"note\": \"x|y\\nz\", \"paid\": \"?\", \"meta\": 1}\n\
             {\"id\": 4, \"note\": \"\\u0001\", \"paid\": null, \"meta\": null}\n"
        );
    }

    #[test]
    fn markdown_escapes_pipes_and_breaks() {
        assert_eq!(
            written(Format::Markdown),
            "| id | note | paid | meta |\n\
             | --- | --- | --- | --- |\n\
             | 1 | a, \"b\" | t | {\"k\": 1} |\n\
             | 007 | NULL | f | NULL |\n\
             | 2 |  | NULL | [] |\n\
             | 3 | x\\|y<br>z | ? | 1 |\n\
             | 4 | \u{1} | NULL | NULL |\n"
        );
    }
}
