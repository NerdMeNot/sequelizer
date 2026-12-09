//! Reading a delimited text file for import: how it is written (the
//! delimiter, whether the first line names the columns), its records and
//! the line each starts on, a guess at each column's type from its
//! values, and which of a table's columns each file column goes into.
//! No IO: the caller reads the file.

/// Why a file can't be read as delimited text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unreadable {
    /// Not UTF-8: the byte offset where it stops being.
    NotUtf8 {
        at: usize,
    },
    Empty,
    /// A quoted field never closes: the line it opened on.
    OpenQuote {
        line: u32,
    },
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotUtf8 { at } => write!(
                f,
                "the file isn't UTF-8 text (byte {at} isn't); save it as UTF-8 and try again"
            ),
            Self::Empty => write!(f, "the file is empty"),
            Self::OpenQuote { line } => {
                write!(f, "a quoted field opened on line {line} never closes")
            }
        }
    }
}

/// One record of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The line it starts on, from 1.
    pub line: u32,
    pub fields: Vec<Box<str>>,
}

/// A file read whole. The default is a file with nothing in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delimited {
    pub delimiter: char,
    /// The first line's names, when it names the columns.
    pub header: Option<Vec<Box<str>>>,
    pub records: Vec<Record>,
    /// The widest record's fields: the file's columns.
    pub columns: usize,
}

/// The delimiter the first line uses most: comma, semicolon, tab or bar.
fn delimiter_of(text: &str) -> char {
    let first = text.lines().next().unwrap_or_default();
    [',', ';', '\t', '|']
        .into_iter()
        .max_by_key(|d| first.matches(*d).count())
        .filter(|d| first.contains(*d))
        .unwrap_or(',')
}

/// The records of `text`, RFC 4180 style: `"` quotes a field, `""` is a
/// quote inside one, a quoted field may hold line breaks.
fn records(text: &str, delimiter: char) -> Result<Vec<Record>, Unreadable> {
    let mut out = Vec::new();
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut line: u32 = 1;
    let mut start = 1;
    let mut opened = 1;
    let mut chars = text.chars().peekable();
    // Whether anything was read since the last record ended.
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, c) => {
                if c == '\n' {
                    line += 1;
                }
                field.push(c);
            }
            (false, '"') if field.is_empty() => {
                quoted = true;
                opened = line;
            }
            (false, c) if c == delimiter => fields.push(std::mem::take(&mut field).into()),
            (false, '\r') if chars.peek() == Some(&'\n') => {}
            (false, '\n' | '\r') => {
                fields.push(std::mem::take(&mut field).into());
                out.push(Record {
                    line: start,
                    fields: std::mem::take(&mut fields),
                });
                line += 1;
                start = line;
                any = false;
            }
            (false, c) => field.push(c),
        }
    }
    if quoted {
        return Err(Unreadable::OpenQuote { line: opened });
    }
    if any {
        fields.push(field.into());
        out.push(Record {
            line: start,
            fields,
        });
    }
    // Blank lines are no records.
    out.retain(|r| !(r.fields.len() == 1 && r.fields.first().is_some_and(|f| f.is_empty())));
    Ok(out)
}

/// Whether a first record names columns: every field filled, none alike,
/// and none a number, a date or a yes/no.
fn names_columns(first: &Record) -> bool {
    let names = &first.fields;
    let filled = names.iter().all(|n| !n.trim().is_empty());
    let distinct = names
        .iter()
        .enumerate()
        .all(|(i, n)| names.iter().skip(i + 1).all(|m| m != n));
    let wordy = names
        .iter()
        .all(|n| Guess::of(std::iter::once(&**n)).kind == Kind::Text);
    filled && distinct && wordy
}

/// Reads `bytes` as delimited text.
///
/// # Errors
/// When it isn't UTF-8, is empty, or a quoted field never closes.
pub fn read(bytes: &[u8]) -> Result<Delimited, Unreadable> {
    let text = std::str::from_utf8(bytes).map_err(|e| Unreadable::NotUtf8 {
        at: e.valid_up_to(),
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err(Unreadable::Empty);
    }
    let delimiter = delimiter_of(text);
    let mut all = records(text, delimiter)?;
    let header = match all.split_first() {
        Some((first, _)) if names_columns(first) => Some(all.remove(0).fields),
        _ => None,
    };
    let columns = all
        .iter()
        .map(|r| r.fields.len())
        .chain(header.as_ref().map(Vec::len))
        .max()
        .unwrap_or(0);
    Ok(Delimited {
        delimiter,
        header,
        records: all,
        columns,
    })
}

impl Default for Delimited {
    fn default() -> Self {
        Self {
            delimiter: ',',
            header: None,
            records: Vec::new(),
            columns: 0,
        }
    }
}

impl Delimited {
    /// Column `i`'s name: the header's, or `column_<n>`.
    #[must_use]
    pub fn name(&self, i: usize) -> String {
        self.header
            .as_ref()
            .and_then(|h| h.get(i))
            .map_or_else(|| format!("column_{}", i + 1), |n| n.trim().to_owned())
    }

    /// Column `i`'s values, record by record (`""` where a record is short).
    pub fn values(&self, i: usize) -> impl Iterator<Item = &str> {
        self.records
            .iter()
            .map(move |r| r.fields.get(i).map_or("", |f| &**f))
    }
}

/// What a column's values look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Whole numbers that fit 32 bits.
    Integer,
    /// Whole numbers that need 64.
    BigInteger,
    /// Decimal numbers.
    Decimal,
    Boolean,
    /// `2027-03-31`.
    Date,
    /// `2027-03-31 12:00:00`, with or without a zone.
    Timestamp,
    Text,
}

/// A guess at a column's type, from its values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guess {
    pub kind: Kind,
    /// Some values look like dates written another way (`31/03/2027`):
    /// how many.
    pub other_dates: usize,
    /// How many values were empty (taken as NULL).
    pub empty: usize,
}

fn is_whole(v: &str) -> bool {
    let digits = v.strip_prefix(['-', '+']).unwrap_or(v);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_decimal(v: &str) -> bool {
    let digits = v.strip_prefix(['-', '+']).unwrap_or(v);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    !(whole.is_empty() && fraction.is_empty())
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.bytes().all(|b| b.is_ascii_digit())
}

fn is_boolean(v: &str) -> bool {
    matches!(
        v.to_ascii_lowercase().as_str(),
        "true" | "false" | "t" | "f" | "yes" | "no"
    )
}

/// `yyyy-mm-dd`.
fn is_date(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 10
        && b.get(4) == Some(&b'-')
        && b.get(7) == Some(&b'-')
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// `dd/mm/yyyy`, `mm/dd/yyyy`, `dd.mm.yyyy`: a date written another way.
fn is_other_date(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 10
        && b.get(2) == b.get(5)
        && matches!(b.get(2), Some(b'/' | b'.' | b'-'))
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 2 || i == 5 || c.is_ascii_digit())
}

/// A date, then `T` or a space, then a time.
fn is_timestamp(v: &str) -> bool {
    v.get(..10).is_some_and(is_date)
        && matches!(v.as_bytes().get(10), Some(b'T' | b' '))
        && v.get(11..13)
            .is_some_and(|h| h.bytes().all(|b| b.is_ascii_digit()))
        && v.as_bytes().get(13) == Some(&b':')
}

impl Guess {
    /// The narrowest kind every non-empty value fits; text when none.
    pub fn of<'a>(values: impl Iterator<Item = &'a str>) -> Self {
        let mut empty = 0;
        let mut other_dates = 0;
        let mut seen = 0;
        let mut fits = [true; 6];
        let mut big = false;
        for value in values.map(str::trim) {
            if value.is_empty() {
                empty += 1;
                continue;
            }
            seen += 1;
            let whole = is_whole(value);
            if whole && value.parse::<i32>().is_err() {
                big = true;
            }
            let other = is_other_date(value);
            other_dates += usize::from(other);
            let tests = [
                whole && value.parse::<i64>().is_ok(),
                is_decimal(value),
                is_boolean(value),
                is_date(value) || other,
                is_timestamp(value),
                true,
            ];
            for (fit, test) in fits.iter_mut().zip(tests) {
                *fit &= test;
            }
        }
        let [whole, decimal, boolean, date, timestamp, _] = fits;
        let kind = match () {
            () if seen == 0 => Kind::Text,
            () if whole && big => Kind::BigInteger,
            () if whole => Kind::Integer,
            () if decimal => Kind::Decimal,
            () if boolean => Kind::Boolean,
            () if date => Kind::Date,
            () if timestamp => Kind::Timestamp,
            () => Kind::Text,
        };
        Self {
            kind,
            other_dates: if kind == Kind::Date { other_dates } else { 0 },
            empty,
        }
    }
}

/// How a file column was matched to a table's column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matched {
    /// The same name, letter case aside.
    Same,
    /// The column's name starts with the file's (`starts` → `starts_on`),
    /// or the other way round.
    Like,
}

/// The name as compared: lower case, letters and digits only.
fn folded(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The table column a file column named `name` goes into, if one fits:
/// the same name first, then a likely one. `taken` are columns already
/// matched to other file columns.
#[must_use]
pub fn match_column(name: &str, columns: &[&str], taken: &[usize]) -> Option<(usize, Matched)> {
    let wanted = folded(name);
    if wanted.is_empty() {
        return None;
    }
    let free = || {
        columns
            .iter()
            .enumerate()
            .filter(|(i, _)| !taken.contains(i))
    };
    free()
        .find(|(_, c)| folded(c) == wanted)
        .map(|(i, _)| (i, Matched::Same))
        .or_else(|| {
            free()
                .find(|(_, c)| {
                    let c = folded(c);
                    c.len() > 2
                        && wanted.len() > 2
                        && (c.starts_with(&wanted) || wanted.starts_with(&c))
                })
                .map(|(i, _)| (i, Matched::Like))
        })
}

#[cfg(test)]
mod tests {
    use super::{Guess, Kind, Matched, Unreadable, match_column, read};

    #[test]
    fn a_file_is_read_with_its_header_quotes_and_lines() {
        let file = "\u{feff}code,discount,notes\r\nSPRING10,10,\"two\nlines\"\n\nEASTER5,5,\"say \"\"hi\"\"\"\nLAST,,";
        let read = read(file.as_bytes()).unwrap();
        assert_eq!(read.delimiter, ',');
        assert_eq!(
            read.header,
            Some(vec!["code".into(), "discount".into(), "notes".into()])
        );
        let lines: Vec<_> = read.records.iter().map(|r| r.line).collect();
        assert_eq!(lines, [2, 5, 6]);
        assert_eq!(
            read.records.first().map(|r| r.fields.clone()),
            Some(vec!["SPRING10".into(), "10".into(), "two\nlines".into()])
        );
        assert_eq!(
            read.values(2).collect::<Vec<_>>(),
            ["two\nlines", "say \"hi\"", ""]
        );
        assert_eq!(read.columns, 3);
    }

    #[test]
    fn delimiters_and_headless_files_are_told() {
        let read = read(b"1;2027-03-01\n2;2027-03-02\n").unwrap();
        assert_eq!((read.delimiter, read.header.is_none()), (';', true));
        assert_eq!(read.name(1), "column_2");
        let tabs = super::read(b"a\tb\n1\t2\n").unwrap();
        assert_eq!(tabs.delimiter, '\t');
    }

    #[test]
    fn what_cant_be_read_says_why() {
        assert_eq!(read(b" \n "), Err(Unreadable::Empty));
        assert_eq!(
            read(b"a,b\n\"x,y\n"),
            Err(Unreadable::OpenQuote { line: 2 })
        );
        assert_eq!(read(b"a,\xff"), Err(Unreadable::NotUtf8 { at: 2 }));
    }

    #[test]
    fn types_are_guessed_from_the_values() {
        let kind = |values: &[&str]| Guess::of(values.iter().copied()).kind;
        assert_eq!(kind(&["10", "5", "", "-15"]), Kind::Integer);
        assert_eq!(kind(&["10", "9999999999"]), Kind::BigInteger);
        assert_eq!(kind(&["10", "2.50"]), Kind::Decimal);
        assert_eq!(kind(&["yes", "no", "TRUE"]), Kind::Boolean);
        assert_eq!(kind(&["2027-03-31", "2027-04-01"]), Kind::Date);
        assert_eq!(
            kind(&["2027-03-31T10:00:00Z", "2027-03-31 11:00"]),
            Kind::Timestamp
        );
        assert_eq!(kind(&["web", "1"]), Kind::Text);
        assert_eq!(kind(&["", ""]), Kind::Text);
        let mixed = Guess::of(["2027-03-01", "31/03/2027", "30/03/2027", ""].into_iter());
        assert_eq!(
            (mixed.kind, mixed.other_dates, mixed.empty),
            (Kind::Date, 2, 1)
        );
    }

    #[test]
    fn file_columns_find_table_columns() {
        let columns = ["code", "percent_off", "starts_on", "ends_on", "channel"];
        assert_eq!(
            match_column("Code", &columns, &[]),
            Some((0, Matched::Same))
        );
        assert_eq!(
            match_column("starts", &columns, &[]),
            Some((2, Matched::Like))
        );
        assert_eq!(match_column("discount", &columns, &[]), None);
        assert_eq!(match_column("code", &columns, &[0]), None);
    }
}
