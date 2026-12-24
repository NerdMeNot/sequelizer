//! Rows written as an Excel workbook (`.xlsx`): one sheet, numbers as
//! numbers, everything else as text exactly as the server wrote it. A
//! workbook is a zip of small XML files; the sheet goes in last, not
//! compressed, so rows are written as they are read and only its size and
//! checksum are filled in at the end. No IO: the caller writes the bytes.

use std::fmt::Write as _;

use crate::export::Kind;

/// Excel opens no more rows than this in a sheet.
pub const MOST_ROWS: u32 = 1_048_576;
/// Nor more characters than this in a cell: longer text is cut.
const MOST_CHARS: usize = 32_767;
/// Digits a number keeps in Excel; a longer one is written as text.
const EXACT_DIGITS: usize = 15;

const SHEET: &str = "xl/worksheets/sheet1.xml";
const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const SHEET_HEAD: &str =
    r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#;
const SHEET_TAIL: &str = "</sheetData></worksheet>";

/// The workbook's files besides its sheet.
const PARTS: [(&str, &str); 4] = [
    (
        "[Content_Types].xml",
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
    ),
    (
        "_rels/.rels",
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
    ),
    (
        "xl/workbook.xml",
        r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Rows" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
    ),
    (
        "xl/_rels/workbook.xml.rels",
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
    ),
];

/// Why a sheet can't take more rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    /// Past [`MOST_ROWS`].
    Rows,
    /// Past the 4 GB a workbook's file can be.
    Bytes,
}

/// The checksum a zip keeps of each file: CRC-32.
#[derive(Debug, Clone, Copy)]
struct Crc(u32);

/// The checksum of each half byte.
const TABLE: [u32; 16] = [
    0x0000_0000,
    0x1DB7_1064,
    0x3B6E_20C8,
    0x26D9_30AC,
    0x76DC_4190,
    0x6B6B_51F4,
    0x4DB2_6158,
    0x5005_713C,
    0xEDB8_8320,
    0xF00F_9344,
    0xD6D6_A3E8,
    0xCB61_B38C,
    0x9B64_C2B0,
    0x86D3_D2D4,
    0xA00A_E278,
    0xBDBD_F21C,
];

impl Crc {
    const fn new() -> Self {
        Self(u32::MAX)
    }

    fn with(self, bytes: &[u8]) -> Self {
        let half = |crc: u32| {
            let [low, ..] = crc.to_le_bytes();
            let at = usize::from(low & 0xF);
            TABLE.get(at).copied().unwrap_or_default() ^ (crc >> 4)
        };
        Self(
            bytes
                .iter()
                .fold(self.0, |crc, byte| half(half(crc ^ u32::from(*byte)))),
        )
    }

    const fn done(self) -> u32 {
        !self.0
    }
}

/// A file already in the zip, for its list at the end.
#[derive(Debug, Clone, Copy)]
struct Entry {
    name: &'static str,
    crc: u32,
    size: u32,
    at: u32,
}

/// What a zip says of a file, in its local header and in the list at the
/// end alike: version, flags (names are UTF-8), not compressed, and a
/// date (1 January 1980, the earliest there is).
fn described(entry: &Entry, out: &mut Vec<u8>) {
    for short in [20_u16, 0x0800, 0, 0, 0x0021] {
        out.extend(short.to_le_bytes());
    }
    for long in [entry.crc, entry.size, entry.size] {
        out.extend(long.to_le_bytes());
    }
    let name = u16::try_from(entry.name.len()).unwrap_or_default();
    out.extend(name.to_le_bytes());
    out.extend(0_u16.to_le_bytes());
}

fn local_header(entry: &Entry, out: &mut Vec<u8>) {
    out.extend(b"PK\x03\x04");
    described(entry, out);
    out.extend(entry.name.as_bytes());
}

/// Bytes from the start of a file's local header to its checksum.
const TO_CRC: u32 = 14;

/// A workbook being written, a row at a time.
#[derive(Debug)]
pub struct Workbook {
    entries: Vec<Entry>,
    /// Where the sheet's local header starts, and its own bytes.
    sheet_at: u32,
    data_at: u32,
    crc: Crc,
    size: u64,
    rows: u32,
    cut: u64,
}

/// How a workbook ends: `tail` goes after everything written, then
/// `patch` over what is at `patch_at`.
#[derive(Debug)]
pub struct End {
    pub tail: Vec<u8>,
    pub patch_at: u64,
    pub patch: [u8; 12],
    /// Values cut to what a cell holds.
    pub cut: u64,
}

impl Workbook {
    /// A new workbook, and the bytes it starts with.
    #[must_use]
    pub fn new() -> (Self, Vec<u8>) {
        let mut out = Vec::with_capacity(2_048);
        let mut entries = Vec::with_capacity(PARTS.len() + 1);
        let here = |out: &Vec<u8>| u32::try_from(out.len()).unwrap_or(u32::MAX);
        for (name, xml) in PARTS {
            let entry = Entry {
                name,
                crc: Crc::new().with(HEAD.as_bytes()).with(xml.as_bytes()).done(),
                size: u32::try_from(HEAD.len() + xml.len()).unwrap_or(u32::MAX),
                at: here(&out),
            };
            local_header(&entry, &mut out);
            out.extend(HEAD.as_bytes());
            out.extend(xml.as_bytes());
            entries.push(entry);
        }
        let sheet_at = here(&out);
        let sheet = Entry {
            name: SHEET,
            crc: 0,
            size: 0,
            at: sheet_at,
        };
        local_header(&sheet, &mut out);
        let data_at = here(&out);
        let book = Self {
            entries,
            sheet_at,
            data_at,
            crc: Crc::new(),
            size: 0,
            rows: 0,
            cut: 0,
        };
        let mut head = String::with_capacity(HEAD.len() + SHEET_HEAD.len());
        head.push_str(HEAD);
        head.push_str(SHEET_HEAD);
        let book = book.counting(&head);
        out.extend(head.as_bytes());
        (book, out)
    }

    fn counting(self, text: &str) -> Self {
        Self {
            crc: self.crc.with(text.as_bytes()),
            size: self.size + text.len() as u64,
            ..self
        }
    }

    /// One row, added to `out`: `values` in order with each one's kind.
    ///
    /// # Errors
    /// The sheet is full; `out` is left as it was.
    pub fn row<'v>(
        &mut self,
        values: impl Iterator<Item = (Option<&'v str>, Kind)>,
        out: &mut String,
    ) -> Result<(), Full> {
        if self.rows >= MOST_ROWS {
            return Err(Full::Rows);
        }
        let start = out.len();
        out.push_str("<row>");
        let mut cut = 0;
        for (value, kind) in values {
            cut += u64::from(cell(value, kind, out));
        }
        out.push_str("</row>");
        let written = out.get(start..).unwrap_or_default();
        let size = self.size + written.len() as u64;
        // Room for the end and the zip's list, both far smaller.
        if size > u64::from(u32::MAX) - 65_536 {
            out.truncate(start);
            return Err(Full::Bytes);
        }
        self.crc = self.crc.with(written.as_bytes());
        self.size = size;
        self.rows += 1;
        self.cut += cut;
        Ok(())
    }

    /// Ends the sheet and the workbook.
    #[must_use]
    pub fn end(self) -> End {
        let book = self.counting(SHEET_TAIL);
        let size = u32::try_from(book.size).unwrap_or(u32::MAX);
        let crc = book.crc.done();
        let list_at = book.data_at.saturating_add(size);
        let mut tail = SHEET_TAIL.as_bytes().to_vec();
        let before = tail.len();
        let sheet = Entry {
            name: SHEET,
            crc,
            size,
            at: book.sheet_at,
        };
        let entries = book.entries.iter().chain(std::iter::once(&sheet));
        for entry in entries {
            tail.extend(b"PK\x01\x02");
            tail.extend(20_u16.to_le_bytes());
            described(entry, &mut tail);
            // No comment, on the first disk, nothing of the system's.
            tail.extend([0_u8; 10]);
            tail.extend(entry.at.to_le_bytes());
            tail.extend(entry.name.as_bytes());
        }
        let list = u32::try_from(tail.len() - before).unwrap_or_default();
        let count = u16::try_from(book.entries.len() + 1).unwrap_or_default();
        tail.extend(b"PK\x05\x06");
        tail.extend([0_u8; 4]);
        tail.extend(count.to_le_bytes());
        tail.extend(count.to_le_bytes());
        tail.extend(list.to_le_bytes());
        tail.extend(list_at.to_le_bytes());
        tail.extend(0_u16.to_le_bytes());
        let mut patch = [0; 12];
        let sums = [crc, size, size].into_iter().flat_map(u32::to_le_bytes);
        for (to, from) in patch.iter_mut().zip(sums) {
            *to = from;
        }
        End {
            tail,
            patch_at: u64::from(book.sheet_at) + u64::from(TO_CRC),
            patch,
            cut: book.cut,
        }
    }
}

/// Whether Excel would keep every digit of `text` as a number.
fn exact_number(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let plain = |b: u8| b.is_ascii_digit() || b == b'.';
    let count = digits.bytes().filter(u8::is_ascii_digit).count();
    count > 0
        && count <= EXACT_DIGITS
        && digits.bytes().all(plain)
        && digits.bytes().filter(|b| *b == b'.').count() <= 1
        && !digits.starts_with('.')
        && !digits.ends_with('.')
}

/// One cell; whether its text was cut.
fn cell(value: Option<&str>, kind: Kind, out: &mut String) -> bool {
    match (value, kind) {
        (None, _) => {
            out.push_str("<c/>");
            false
        }
        (Some(text), Kind::Number) if exact_number(text) => {
            // Writing to a String can't fail.
            write!(out, "<c><v>{text}</v></c>").ok();
            false
        }
        (Some("t" | "true"), Kind::Bool) => {
            out.push_str(r#"<c t="b"><v>1</v></c>"#);
            false
        }
        (Some("f" | "false"), Kind::Bool) => {
            out.push_str(r#"<c t="b"><v>0</v></c>"#);
            false
        }
        (Some(text), _) => {
            out.push_str(r#"<c t="inlineStr"><is><t xml:space="preserve">"#);
            // Excel counts UTF-16 units.
            let mut units = 0;
            let mut cut = false;
            for c in text.chars() {
                units += c.len_utf16();
                if units > MOST_CHARS {
                    cut = true;
                    break;
                }
                xml_char(c, out);
            }
            out.push_str("</t></is></c>");
            cut
        }
    }
}

/// A character as XML; one XML can't hold is left out.
fn xml_char(c: char, out: &mut String) {
    match c {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '\r' => out.push_str("&#13;"),
        '\t' | '\n' => out.push(c),
        c if u32::from(c) < 0x20 || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
        c => out.push(c),
    }
}

#[cfg(test)]
mod tests {
    use super::{Crc, Full, MOST_CHARS, MOST_ROWS, Workbook, cell, exact_number};
    use crate::export::Kind;

    fn drawn(value: Option<&str>, kind: Kind) -> (String, bool) {
        let mut out = String::new();
        let cut = cell(value, kind, &mut out);
        (out, cut)
    }

    #[test]
    fn the_checksum_is_the_one_zips_use() {
        assert_eq!(Crc::new().with(b"123456789").done(), 0xCBF4_3926);
        assert_eq!(Crc::new().done(), 0);
    }

    #[test]
    fn numbers_stay_exact_and_text_stays_text() {
        assert!(exact_number("301480.50") && exact_number("-7") && exact_number("0"));
        for text in [
            "", "-", "NaN", "Infinity", "1e9", "1.", ".5", "1.2.3", "$3.00",
        ] {
            assert!(!exact_number(text), "{text}");
        }
        // A 19-digit id would lose its last digits as a number.
        assert!(!exact_number("9007199254740993123"));
        assert_eq!(drawn(Some("12.5"), Kind::Number).0, "<c><v>12.5</v></c>");
        // A formula or a leading zero is only text.
        assert!(drawn(Some("=1+1"), Kind::Text).0.contains(">=1+1<"));
        assert!(drawn(Some("007"), Kind::Text).0.contains("inlineStr"));
        assert_eq!(drawn(None, Kind::Text).0, "<c/>");
        assert!(
            drawn(Some("a<b & c\u{1}"), Kind::Text)
                .0
                .contains(">a&lt;b &amp; c<")
        );
    }

    #[test]
    fn a_value_longer_than_a_cell_is_cut_and_counted() {
        let long = "x".repeat(MOST_CHARS + 1);
        let (mut book, _) = Workbook::new();
        let mut out = String::new();
        book.row([(Some(&*long), Kind::Text)].into_iter(), &mut out)
            .unwrap();
        assert_eq!(
            out.matches('x').count(),
            MOST_CHARS + "xml:".matches('x').count()
        );
        assert_eq!(book.end().cut, 1);
    }

    #[test]
    fn a_full_sheet_says_so_and_writes_nothing() {
        let (book, _) = Workbook::new();
        let mut book = Workbook {
            rows: MOST_ROWS,
            ..book
        };
        let mut out = String::new();
        let row = [(Some("1"), Kind::Number)];
        assert_eq!(book.row(row.into_iter(), &mut out), Err(Full::Rows));
        assert_eq!(out, "");
    }

    #[test]
    fn its_sizes_and_places_agree() {
        let (mut book, start) = Workbook::new();
        let mut rows = String::new();
        for n in ["1", "2"] {
            book.row([(Some(n), Kind::Number)].into_iter(), &mut rows)
                .unwrap();
        }
        let end = book.end();
        let mut file = start;
        file.extend(rows.as_bytes());
        file.extend(&end.tail);
        let at = usize::try_from(end.patch_at).unwrap();
        file[at..at + 12].copy_from_slice(&end.patch);
        // The last 22 bytes say where the list of files is and how many.
        let end = &file[file.len() - 22..];
        assert_eq!(&end[..4], b"PK\x05\x06");
        assert_eq!(end[10], 5);
        let files = u32::from_le_bytes(end[16..20].try_into().unwrap());
        let files = usize::try_from(files).unwrap();
        assert_eq!(&file[files..files + 4], b"PK\x01\x02");
    }
}
