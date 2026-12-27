//! Reading a delimited text file for import, a piece at a time, so a
//! file of any size takes the same memory: how it is written (the
//! delimiter, whether the first record names the columns), its records
//! and the line each starts on, a guess at each column's type from all
//! its values, and which of a table's columns each file column goes into.
//! No IO: the caller reads the file and feeds it in.

/// The longest record read: past it the file isn't the kind of text
/// that imports (a binary file, or a quote that never closes).
pub const LONGEST_RECORD: usize = 16 * 1024 * 1024;

/// The most fields a record may have: PostgreSQL's limit on a table's
/// columns.
pub const WIDEST_RECORD: usize = 1600;

/// Why a file can't be read as delimited text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unreadable {
    /// Not UTF-8: the line where it stops being.
    NotUtf8 {
        line: u32,
    },
    Empty,
    /// A quoted field never closes: the line it opened on.
    OpenQuote {
        line: u32,
    },
    /// A record longer than [`LONGEST_RECORD`]: the line it starts on.
    TooLong {
        line: u32,
    },
    /// A record with more fields than [`WIDEST_RECORD`].
    TooWide {
        line: u32,
    },
    /// A NUL byte, which no text has.
    Nul {
        line: u32,
    },
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotUtf8 { line } => write!(
                f,
                "line {line} isn't UTF-8 text; save the file as UTF-8 and try again"
            ),
            Self::Empty => write!(f, "the file is empty"),
            Self::OpenQuote { line } => {
                write!(f, "a quoted field opened on line {line} never closes")
            }
            Self::TooLong { line } => write!(
                f,
                "the record on line {line} is over {} MB: this doesn't look like a delimited text file",
                LONGEST_RECORD / (1024 * 1024)
            ),
            Self::TooWide { line } => write!(
                f,
                "the record on line {line} has over {WIDEST_RECORD} fields, more than a table can have"
            ),
            Self::Nul { line } => write!(
                f,
                "line {line} has a NUL byte: this doesn't look like a text file"
            ),
        }
    }
}

/// One record of the file: its fields in one string.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    /// The line it starts on, from 1.
    pub line: u32,
    text: String,
    /// Where each field ends in `text`.
    ends: Vec<usize>,
}

impl Record {
    #[must_use]
    pub const fn new(line: u32) -> Self {
        Self {
            line,
            text: String::new(),
            ends: Vec::new(),
        }
    }

    /// The record with `field` after its others.
    #[must_use]
    pub fn with(mut self, field: &str) -> Self {
        self.text.push_str(field);
        self.ends.push(self.text.len());
        self
    }

    /// How many fields it has.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.ends.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Field `i`, if the record has one.
    #[must_use]
    pub fn get(&self, i: usize) -> Option<&str> {
        let end = *self.ends.get(i)?;
        let start = match i.checked_sub(1) {
            Some(before) => *self.ends.get(before)?,
            None => 0,
        };
        self.text.get(start..end)
    }

    pub fn fields(&self) -> impl Iterator<Item = &str> {
        (0..self.len()).filter_map(|i| self.get(i))
    }

    /// The bytes its fields take.
    #[must_use]
    pub const fn size(&self) -> usize {
        self.text.len()
    }
}

/// The delimiter the first line uses most: comma, semicolon, tab or bar.
#[must_use]
pub fn delimiter_of(start: &[u8]) -> char {
    let first = start.split(|b| *b == b'\n').next().unwrap_or_default();
    b",;\t|"
        .iter()
        .map(|&d| {
            (
                d,
                first.iter().fold(0_usize, |n, b| n + usize::from(*b == d)),
            )
        })
        .filter(|(_, n)| *n > 0)
        .max_by_key(|(_, n)| *n)
        .map_or(',', |(d, _)| char::from(d))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Unquoted,
    Quoted,
    /// A quote inside a quoted field: a `""` if another follows, else the
    /// field's end.
    QuoteInQuoted,
}

/// Reads records from a file fed a piece at a time, RFC 4180 style: `"`
/// quotes a field, `""` is a quote inside one, a quoted field may hold
/// line breaks. Its one record buffer is reused: steady reading
/// allocates nothing.
#[derive(Debug)]
pub struct Parser {
    delimiter: u8,
    record: Record,
    bytes: Vec<u8>,
    field_start: usize,
    state: State,
    /// The last byte ended a record with `\r`: a `\n` next is part of it.
    after_cr: bool,
    /// Anything read since the last record ended.
    any: bool,
    line: u32,
    opened: u32,
    /// How much of a byte order mark the file has begun with, while it
    /// still may: it is dropped, even split between pieces.
    bom: Option<usize>,
}

const BOM: [u8; 3] = [0xef, 0xbb, 0xbf];

impl Parser {
    /// A parser for fields split by `delimiter` (one of comma, semicolon,
    /// tab or bar; anything else reads as comma).
    #[must_use]
    pub fn new(delimiter: char) -> Self {
        Self {
            delimiter: u8::try_from(delimiter)
                .ok()
                .filter(u8::is_ascii)
                .unwrap_or(b','),
            record: Record::new(1),
            bytes: Vec::new(),
            field_start: 0,
            state: State::Unquoted,
            after_cr: false,
            any: false,
            line: 1,
            opened: 1,
            bom: Some(0),
        }
    }

    /// Reads `bytes`, the file's next piece, calling `each` with every
    /// record it completes (blank lines are no records).
    ///
    /// # Errors
    /// See [`Unreadable`].
    pub fn feed(&mut self, bytes: &[u8], each: &mut impl FnMut(&Record)) -> Result<(), Unreadable> {
        for &b in bytes {
            if let Some(matched) = self.bom {
                if BOM.get(matched) == Some(&b) {
                    self.bom = (matched + 1 < BOM.len()).then_some(matched + 1);
                    continue;
                }
                self.unheld(matched, each)?;
            }
            self.byte(b, each)?;
        }
        Ok(())
    }

    /// The start of a byte order mark held back, read after all: the
    /// file doesn't begin with one.
    fn unheld(&mut self, matched: usize, each: &mut impl FnMut(&Record)) -> Result<(), Unreadable> {
        self.bom = None;
        for &b in BOM.get(..matched).unwrap_or_default() {
            self.byte(b, each)?;
        }
        Ok(())
    }

    fn byte(&mut self, b: u8, each: &mut impl FnMut(&Record)) -> Result<(), Unreadable> {
        if b == 0 {
            return Err(Unreadable::Nul { line: self.line });
        }
        if std::mem::take(&mut self.after_cr) && b == b'\n' {
            return Ok(());
        }
        self.any = true;
        match self.state {
            State::Quoted => match b {
                b'"' => self.state = State::QuoteInQuoted,
                b'\n' => {
                    self.line += 1;
                    self.bytes.push(b);
                }
                _ => self.bytes.push(b),
            },
            State::QuoteInQuoted if b == b'"' => {
                self.bytes.push(b);
                self.state = State::Quoted;
            }
            State::QuoteInQuoted | State::Unquoted => {
                self.state = State::Unquoted;
                self.unquoted(b, each)?;
            }
        }
        if self.bytes.len() > LONGEST_RECORD {
            return Err(Unreadable::TooLong {
                line: self.record.line,
            });
        }
        Ok(())
    }

    fn unquoted(&mut self, b: u8, each: &mut impl FnMut(&Record)) -> Result<(), Unreadable> {
        match b {
            b'"' if self.bytes.len() == self.field_start => {
                self.state = State::Quoted;
                self.opened = self.line;
            }
            d if d == self.delimiter => self.end_field()?,
            b'\r' => {
                self.end_record(each)?;
                self.after_cr = true;
            }
            b'\n' => self.end_record(each)?,
            _ => self.bytes.push(b),
        }
        Ok(())
    }

    fn end_field(&mut self) -> Result<(), Unreadable> {
        if self.record.ends.len() >= WIDEST_RECORD {
            return Err(Unreadable::TooWide {
                line: self.record.line,
            });
        }
        self.record.ends.push(self.bytes.len());
        self.field_start = self.bytes.len();
        Ok(())
    }

    fn end_record(&mut self, each: &mut impl FnMut(&Record)) -> Result<(), Unreadable> {
        self.end_field()?;
        let blank = self.record.ends.len() == 1 && self.bytes.trim_ascii().is_empty();
        if !blank {
            // The buffer is moved into the record and back: no copy.
            let bytes = std::mem::take(&mut self.bytes);
            self.record.text = String::from_utf8(bytes).map_err(|_| Unreadable::NotUtf8 {
                line: self.record.line,
            })?;
            each(&self.record);
            self.bytes = std::mem::take(&mut self.record.text).into_bytes();
        }
        self.bytes.clear();
        self.record.ends.clear();
        self.field_start = 0;
        self.line += 1;
        self.record.line = self.line;
        self.any = false;
        Ok(())
    }

    /// The end of the file: the last record, if it has no line break.
    ///
    /// # Errors
    /// When a quoted field is still open, or as [`Parser::feed`].
    pub fn finish(mut self, each: &mut impl FnMut(&Record)) -> Result<(), Unreadable> {
        if let Some(matched) = self.bom {
            self.unheld(matched, each)?;
        }
        if self.state == State::Quoted {
            return Err(Unreadable::OpenQuote { line: self.opened });
        }
        if self.any {
            self.end_record(each)?;
        }
        Ok(())
    }
}

/// Whether a first record names columns: every field filled, none alike,
/// and none a number, a date or a yes/no.
fn names_columns(first: &Record) -> bool {
    let filled = first.fields().all(|n| !n.trim().is_empty());
    let distinct = first
        .fields()
        .enumerate()
        .all(|(i, n)| first.fields().skip(i + 1).all(|m| m != n));
    let wordy = first
        .fields()
        .all(|n| Guess::of(std::iter::once(n)).kind == Kind::Text);
    filled && distinct && wordy
}

/// What is learnt of one file column as the file is read.
#[derive(Debug, Clone)]
struct Learning {
    guesser: Guesser,
    /// Its first two different values, each cut to [`SAMPLE`] characters.
    sample: Vec<Box<str>>,
}

/// The characters of a column's sample shown.
const SAMPLE: usize = 40;

/// The first `SAMPLE + 1` characters of `value`: enough to show that it
/// goes on.
fn cut(value: &str) -> &str {
    value
        .char_indices()
        .nth(SAMPLE + 1)
        .map_or(value, |(at, _)| value.get(..at).unwrap_or(value))
}

/// A file's columns learnt record by record: its header, if the first
/// record is one, each column's values' type and a sample, and how many
/// records there are. Holds nothing of the records themselves.
#[derive(Debug, Clone, Default)]
pub struct Survey {
    /// Whether the first record names the columns, where a person said.
    told: Option<bool>,
    header: Option<Vec<Box<str>>>,
    columns: Vec<Learning>,
    records: u64,
}

/// One file column, as the survey found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileColumn {
    /// The header's name, or `column_<n>`.
    pub name: Box<str>,
    /// Its first two different values, shortened.
    pub sample: Box<str>,
    pub guess: Guess,
}

/// What a survey found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Surveyed {
    /// The first record names the columns (and isn't imported).
    pub header: bool,
    pub columns: Vec<FileColumn>,
    /// Records to import.
    pub records: u64,
}

impl Survey {
    /// One that is told whether the first record names the columns, or
    /// with `None` judges by what it holds.
    #[must_use]
    pub fn told(header: Option<bool>) -> Self {
        Self {
            told: header,
            ..Self::default()
        }
    }

    /// Learns from the file's next record.
    pub fn add(&mut self, record: &Record) {
        if self.header.is_none()
            && self.records == 0
            && self.told.unwrap_or_else(|| names_columns(record))
        {
            self.header = Some(record.fields().map(|n| n.trim().into()).collect());
            return;
        }
        self.records += 1;
        if self.columns.len() < record.len() {
            self.columns.resize_with(record.len(), || Learning {
                guesser: Guesser::new(),
                sample: Vec::with_capacity(2),
            });
        }
        for (learning, value) in self.columns.iter_mut().zip(record.fields()) {
            learning.guesser.add(value);
            if learning.sample.len() < 2
                && !value.is_empty()
                && learning.sample.iter().all(|s| **s != *cut(value))
            {
                learning.sample.push(cut(value).into());
            }
        }
    }

    /// What was learnt.
    ///
    /// # Errors
    /// When the file had no records at all.
    pub fn finish(self) -> Result<Surveyed, Unreadable> {
        if self.records == 0 && self.header.is_none() {
            return Err(Unreadable::Empty);
        }
        let header = self.header.unwrap_or_default();
        let width = self.columns.len().max(header.len());
        let records = self.records;
        let mut learnt = self.columns.into_iter();
        let columns = (0..width)
            .map(|i| {
                let learning = learnt.next();
                let name = header
                    .get(i)
                    .filter(|name| !name.is_empty())
                    .map_or_else(|| format!("column_{}", i + 1).into(), Box::clone);
                let (guess, sample) = learning.map_or_else(
                    || (Guess::of(std::iter::empty()), String::new()),
                    |l| (l.guesser.finish(records), l.sample.join(", ")),
                );
                let sample = match sample.char_indices().nth(SAMPLE) {
                    Some((at, _)) => format!("{}…", sample.get(..at).unwrap_or_default()),
                    None => sample,
                };
                FileColumn {
                    name,
                    sample: sample.into(),
                    guess,
                }
            })
            .collect();
        Ok(Surveyed {
            header: !header.is_empty(),
            columns,
            records,
        })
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
    ["true", "false", "t", "f", "yes", "no"]
        .iter()
        .any(|w| v.eq_ignore_ascii_case(w))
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

/// A [`Guess`] made value by value, as a file is read.
#[derive(Debug, Clone, Copy)]
pub struct Guesser {
    empty: usize,
    other_dates: usize,
    seen: usize,
    /// Whole, decimal, boolean, date, timestamp: what every value so far
    /// fits.
    fits: [bool; 5],
    big: bool,
}

impl Default for Guesser {
    fn default() -> Self {
        Self::new()
    }
}

impl Guesser {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            empty: 0,
            other_dates: 0,
            seen: 0,
            fits: [true; 5],
            big: false,
        }
    }

    pub fn add(&mut self, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            self.empty += 1;
            return;
        }
        self.seen += 1;
        // Once only text fits, nothing more is learnt from the values.
        if !self.fits.contains(&true) {
            return;
        }
        let [whole, decimal, boolean, date, timestamp] = &mut self.fits;
        if *whole {
            *whole = is_whole(value) && value.parse::<i64>().is_ok();
            self.big |= *whole && value.parse::<i32>().is_err();
        }
        *decimal &= is_decimal(value);
        *boolean &= is_boolean(value);
        if *date {
            let other = is_other_date(value);
            self.other_dates += usize::from(other);
            *date = is_date(value) || other;
        }
        *timestamp &= is_timestamp(value);
    }

    /// The narrowest kind every non-empty value fits; text when none.
    /// `records` is how many records the file has: a record too short to
    /// reach the column counts as empty.
    #[must_use]
    pub fn finish(self, records: u64) -> Guess {
        let [whole, decimal, boolean, date, timestamp] = self.fits;
        let kind = match () {
            () if self.seen == 0 => Kind::Text,
            () if whole && self.big => Kind::BigInteger,
            () if whole => Kind::Integer,
            () if decimal => Kind::Decimal,
            () if boolean => Kind::Boolean,
            () if date => Kind::Date,
            () if timestamp => Kind::Timestamp,
            () => Kind::Text,
        };
        let added = self.empty + self.seen;
        let short = usize::try_from(records)
            .unwrap_or(usize::MAX)
            .saturating_sub(added);
        Guess {
            kind,
            other_dates: if kind == Kind::Date {
                self.other_dates
            } else {
                0
            },
            empty: self.empty + short,
        }
    }
}

impl Guess {
    /// The narrowest kind every non-empty value fits; text when none.
    pub fn of<'a>(values: impl Iterator<Item = &'a str>) -> Self {
        let mut guesser = Guesser::new();
        for value in values {
            guesser.add(value);
        }
        guesser.finish(0)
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

/// One file column and where it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column<'a> {
    /// Its place among the file's fields.
    pub file: usize,
    /// The table column it goes into.
    pub name: &'a str,
    /// That column's type (for a new table, the type to make it with).
    pub type_name: &'a str,
}

/// What to import, and where.
#[derive(Debug, Clone, Copy)]
pub struct Plan<'a> {
    pub schema: &'a str,
    pub table: &'a str,
    pub columns: &'a [Column<'a>],
    /// Make the table first, from the columns' types.
    pub create: bool,
    /// The table's key, by column name: a record whose key is already
    /// there updates that row. Without one, every record is a new row.
    pub key: &'a [&'a str],
}

/// Where a blocking import's records come from: the next batch; `None` at the end; why not, when the rest
/// can't be read.
pub type Source<'a> = dyn FnMut() -> Option<Result<Vec<Record>, Box<str>>> + 'a;

/// Rejected records reported one by one; the rest are counted.
pub const SHOWN: usize = 200;

/// How far an import has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Progress {
    #[default]
    Starting,
    /// Records sent to the server so far.
    Sent(u64),
    /// Records tried, of those sent.
    Tried { done: u64, of: u64 },
}

/// One record that didn't go in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub line: u32,
    /// Which of the plan's columns, when the server's error tells.
    pub column: Option<usize>,
    /// The record's value in that column, cut short (`None` for an empty
    /// field, or no column).
    pub value: Option<Box<str>>,
    pub message: Box<str>,
    /// The SQLSTATE; `23505` too for a key already earlier in the file.
    pub code: Box<str>,
}

/// What an import did, or (checked) would do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub inserted: u64,
    pub updated: u64,
    /// The first [`SHOWN`] rejected, in line order.
    pub rejected: Vec<Rejected>,
    /// How many were rejected in all.
    pub failed: u64,
    /// The rejected records, as runs of records next to each other in
    /// the file: the first's line and the last's. A file that fails
    /// throughout is one run.
    pub runs: Vec<(u32, u32)>,
    /// How many were rejected, by SQLSTATE and column.
    pub kinds: Vec<(Box<str>, Option<usize>, u64)>,
}

impl Report {
    /// Whether the record on `line` was rejected.
    #[must_use]
    pub fn rejects(&self, line: u32) -> bool {
        let at = self.runs.partition_point(|(first, _)| *first <= line);
        at.checked_sub(1)
            .and_then(|i| self.runs.get(i))
            .is_some_and(|(_, last)| line <= *last)
    }
}

/// What came of the records so far.
#[derive(Debug, Default)]
pub struct Tally {
    pub report: Report,
    /// The place of the last record refused, for runs of them.
    last: Option<u64>,
}

impl Tally {
    /// Sets the file's record at `at` aside.
    pub fn refuse(&mut self, at: u64, rejected: Rejected) {
        self.report.failed += 1;
        let next = self.last.is_some_and(|last| last + 1 == at);
        match self.report.runs.last_mut() {
            Some(run) if next => run.1 = rejected.line,
            _ => self.report.runs.push((rejected.line, rejected.line)),
        }
        self.last = Some(at);
        let same = |kind: &&mut (Box<str>, Option<usize>, u64)| {
            kind.0 == rejected.code && kind.1 == rejected.column
        };
        match self.report.kinds.iter_mut().find(same) {
            Some(kind) => kind.2 += 1,
            // The code is told with the record too.
            None => self
                .report
                .kinds
                .push((rejected.code.clone(), rejected.column, 1)),
        }
        if self.report.rejected.len() < SHOWN {
            self.report.rejected.push(rejected);
        }
    }

    #[must_use]
    pub fn done(mut self) -> Report {
        self.report
            .kinds
            .sort_by(|a, b| (b.2, &a.0, a.1).cmp(&(a.2, &b.0, b.1)));
        self.report
    }
}

/// The columns of the key among a record's values.
#[must_use]
pub fn key_of<'v, T>(plan: &Plan<'_>, values: &'v [T]) -> Vec<&'v T> {
    plan.key
        .iter()
        .filter_map(|key| plan.columns.iter().position(|c| *c.name == **key))
        .filter_map(|at| values.get(at))
        .collect()
}

/// How the import ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Imported {
    /// Checked (rolled back) or committed.
    Done(Report),
    /// A transaction of the person's is open on this connection.
    InTransaction,
    /// The caller stopped it: rolled back, nothing written.
    Stopped,
    /// The source couldn't be read to its end: rolled back.
    Unreadable(Box<str>),
}

/// What a kind of rejection is, counted: "bad dates", "failed checks".
#[must_use]
pub fn words_for(code: &str, count: u64) -> String {
    let (one, many) = match code {
        "22007" | "22008" => ("bad date", "bad dates"),
        "22P02" | "22003" => ("value of the wrong type", "values of the wrong type"),
        "22001" => ("value too long", "values too long"),
        "23514" => ("failed check", "failed checks"),
        "23502" => ("missing value", "missing values"),
        "23505" => ("repeated key", "repeated keys"),
        "23503" => ("missing reference", "missing references"),
        _ => ("other error", "other errors"),
    };
    format!("{count} {}", if count == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::{
        Guess, Kind, LONGEST_RECORD, Matched, Parser, Record, Survey, Surveyed, Unreadable,
        delimiter_of, match_column,
    };

    /// `bytes` fed in pieces of `piece` bytes: every record, or why not.
    fn records(bytes: &[u8], piece: usize) -> Result<Vec<Record>, Unreadable> {
        let mut parser = Parser::new(delimiter_of(bytes));
        let mut out = Vec::new();
        let mut keep = |r: &Record| out.push(r.clone());
        for chunk in bytes.chunks(piece) {
            parser.feed(chunk, &mut keep)?;
        }
        parser.finish(&mut keep)?;
        Ok(out)
    }

    fn surveyed(bytes: &[u8]) -> Result<Surveyed, Unreadable> {
        told(bytes, None)
    }

    fn told(bytes: &[u8], header: Option<bool>) -> Result<Surveyed, Unreadable> {
        let mut survey = Survey::told(header);
        for record in records(bytes, 7)? {
            survey.add(&record);
        }
        survey.finish()
    }

    fn fields(record: &Record) -> Vec<&str> {
        record.fields().collect()
    }

    #[test]
    fn a_file_is_read_with_its_quotes_and_lines_in_any_pieces() {
        let file = "\u{feff}code,discount,notes\r\nSPRING10,10,\"two\r\nlines\"\n\nEASTER5,5,\"say \"\"hi\"\"\"\rLAST,,";
        let whole = records(file.as_bytes(), file.len()).unwrap();
        // Every way of cutting the file reads the same records: a quote,
        // a CR LF or a BOM may be split between pieces.
        for piece in 1..8 {
            assert_eq!(records(file.as_bytes(), piece).unwrap(), whole, "{piece}");
        }
        let lines: Vec<_> = whole.iter().map(|r| r.line).collect();
        assert_eq!(lines, [1, 2, 5, 6]);
        assert_eq!(
            whole.first().map(fields),
            Some(vec!["code", "discount", "notes"])
        );
        assert_eq!(
            whole.get(1).map(fields),
            Some(vec!["SPRING10", "10", "two\r\nlines"])
        );
        assert_eq!(
            whole.get(2).map(fields),
            Some(vec!["EASTER5", "5", "say \"hi\""])
        );
        assert_eq!(whole.get(3).map(fields), Some(vec!["LAST", "", ""]));
        assert_eq!(whole.get(3).and_then(|r| r.get(3)), None);
    }

    #[test]
    fn a_survey_finds_the_header_types_and_samples_without_keeping_records() {
        let file =
            surveyed(b"code,discount,starts\nA,10,2027-03-01\nB,5,31/03/2027\nA,,\nC\n").unwrap();
        assert!(file.header);
        assert_eq!(file.records, 4);
        let names: Vec<_> = file.columns.iter().map(|c| &*c.name).collect();
        assert_eq!(names, ["code", "discount", "starts"]);
        let column = |i: usize| file.columns.get(i).unwrap();
        assert_eq!(&*column(0).sample, "A, B");
        assert_eq!(column(1).guess.kind, Kind::Integer);
        // The short record counts as empty where it doesn't reach.
        assert_eq!(column(1).guess.empty, 2);
        assert_eq!(
            (column(2).guess.kind, column(2).guess.other_dates),
            (Kind::Date, 1)
        );

        let headless = surveyed(b"1;2027-03-01\n2;2027-03-02\n").unwrap();
        assert!(!headless.header);
        assert_eq!(headless.records, 2);
        assert_eq!(headless.columns.get(1).map(|c| &*c.name), Some("column_2"));
        assert_eq!(delimiter_of(b"a\tb\n1\t2\n"), '\t');
        let long = surveyed(format!("note\n{}\n", "x".repeat(100)).as_bytes()).unwrap();
        assert_eq!(
            long.columns.first().map(|c| c.sample.chars().count()),
            Some(41)
        );
    }

    /// Names that look like values, and values that look like names: what
    /// a person says of the first line stands.
    #[test]
    fn the_first_line_is_what_a_person_says_it_is() {
        let names = |file: &Surveyed| -> Vec<String> {
            file.columns.iter().map(|c| c.name.to_string()).collect()
        };
        let years = b"region,2025,2026,\nnorth,1,2,x\n";
        let guessed = surveyed(years).unwrap();
        assert_eq!((guessed.header, guessed.records), (false, 2));
        let said = told(years, Some(true)).unwrap();
        assert_eq!((said.header, said.records), (true, 1));
        assert_eq!(names(&said), ["region", "2025", "2026", "column_4"]);
        assert_eq!(said.columns.get(1).unwrap().guess.kind, Kind::Integer);

        let words = b"ada,london\ngrace,new york\n";
        assert!(surveyed(words).unwrap().header);
        let said = told(words, Some(false)).unwrap();
        assert_eq!((said.header, said.records), (false, 2));
        assert_eq!(names(&said), ["column_1", "column_2"]);
    }

    #[test]
    fn what_cant_be_read_says_why() {
        assert_eq!(surveyed(b" \n "), Err(Unreadable::Empty));
        assert_eq!(
            records(b"a,b\n\"x,y\n", 3),
            Err(Unreadable::OpenQuote { line: 2 })
        );
        assert_eq!(
            records(b"a\nb,\xff", 2),
            Err(Unreadable::NotUtf8 { line: 2 })
        );
        assert_eq!(records(b"a\nb\0", 2), Err(Unreadable::Nul { line: 2 }));
        assert_eq!(
            records(&vec![b','; 1700], 64),
            Err(Unreadable::TooWide { line: 1 })
        );
        // A file with no line breaks stops at the limit, not at its end.
        let endless = vec![b'x'; LONGEST_RECORD + 2];
        assert_eq!(
            records(&endless, 65536),
            Err(Unreadable::TooLong { line: 1 })
        );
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
