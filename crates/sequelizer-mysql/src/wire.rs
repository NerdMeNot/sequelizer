//! What goes over the wire: packets taken apart and put together. No IO.
//!
//! Sources: MySQL's "Client/Server Protocol" and MariaDB's page of the
//! same name, for what they add to it.

use sequelizer_engine::filter::Family;
use sequelizer_engine::result::{Origin, ResultColumn};

use crate::Error;

/// What Sequelizer asks of a server, by the protocol's own numbers.
pub mod can {
    pub const LONG_PASSWORD: u32 = 1;
    /// An UPDATE says how many rows it found, not how many it changed.
    pub const FOUND_ROWS: u32 = 1 << 1;
    pub const LONG_FLAG: u32 = 1 << 2;
    pub const WITH_DATABASE: u32 = 1 << 3;
    pub const PROTOCOL_41: u32 = 1 << 9;
    pub const TLS: u32 = 1 << 11;
    pub const TRANSACTIONS: u32 = 1 << 13;
    pub const SECURE: u32 = 1 << 15;
    pub const MULTI_RESULTS: u32 = 1 << 17;
    pub const PLUGINS: u32 = 1 << 19;
    pub const ATTRIBUTES: u32 = 1 << 20;
    pub const LONG_ANSWERS: u32 = 1 << 21;
    pub const NO_EOF: u32 = 1 << 24;
    /// Of `MariaDB`'s own, sent apart: a column says it holds JSON.
    pub const SAYS_MORE: u32 = 1 << 3;
}

/// A statement's own mark, before its text.
pub const QUERY: u8 = 0x03;
pub const QUIT: u8 = 0x01;

/// `utf8mb4_general_ci`, the one both know.
pub const UTF8: u8 = 45;
/// Bytes, no text.
const BINARY: u16 = 63;

const IN_TRANSACTION: u16 = 1;
const MORE_RESULTS: u16 = 8;

/// Reads a packet from its start.
#[derive(Debug, Clone, Copy)]
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    /// A number in `count` bytes, the lowest first.
    pub fn number(&mut self, count: usize) -> Option<u64> {
        let bytes = self.take(count)?;
        Some(
            bytes
                .iter()
                .rev()
                .fold(0, |number, byte| (number << 8) | u64::from(*byte)),
        )
    }

    pub fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    pub fn short(&mut self) -> Option<u16> {
        self.number(2)?.try_into().ok()
    }

    pub fn long(&mut self) -> Option<u32> {
        self.number(4)?.try_into().ok()
    }

    /// A number that says its own length.
    pub fn sized(&mut self) -> Option<u64> {
        match self.byte()? {
            small @ 0..=0xfa => Some(small.into()),
            0xfc => self.number(2),
            0xfd => self.number(3),
            0xfe => self.number(8),
            _ => None,
        }
    }

    pub fn text(&mut self) -> Option<&'a [u8]> {
        let length = usize::try_from(self.sized()?).ok()?;
        self.take(length)
    }

    /// Up to a zero byte, or to the end where there is none.
    pub fn until_zero(&mut self) -> &'a [u8] {
        let end = self.0.iter().position(|byte| *byte == 0);
        let whole = self.0;
        let text = whole.get(..end.unwrap_or(whole.len())).unwrap_or_default();
        self.0 = end.and_then(|end| whole.get(end + 1..)).unwrap_or_default();
        text
    }

    /// The next value of a row: `None` past its end.
    pub fn cell(&mut self) -> Option<Value<'a>> {
        if self.0.first() == Some(&0xfb) {
            self.byte()?;
            return Some(Value::Null);
        }
        self.text().map(Value::Text)
    }
}

/// One value of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value<'a> {
    Null,
    Text(&'a [u8]),
}

impl<'a> Value<'a> {
    /// The value's bytes; `None` for NULL.
    pub const fn bytes(self) -> Option<&'a [u8]> {
        match self {
            Self::Null => None,
            Self::Text(bytes) => Some(bytes),
        }
    }
}

/// A text with its length before it.
pub fn put_text(out: &mut Vec<u8>, text: &[u8]) {
    let bytes = u64::try_from(text.len()).unwrap_or(u64::MAX).to_le_bytes();
    let (mark, width) = match text.len() {
        0..=0xfa => (None, 1),
        0xfb..=0xffff => (Some(0xfc), 2),
        0x1_0000..=0x00ff_ffff => (Some(0xfd), 3),
        _ => (Some(0xfe), 8),
    };
    out.extend(mark);
    out.extend(bytes.iter().take(width));
    out.extend_from_slice(text);
}

pub fn garbled() -> Error {
    Error::Unexpected("something this build can't read".into())
}

fn said(bytes: &[u8]) -> Box<str> {
    String::from_utf8_lossy(bytes).into()
}

/// What a server says first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub version: Box<str>,
    /// Its number for this connection, to stop what runs in it.
    pub id: u32,
    pub can: u32,
    /// `MariaDB`'s own.
    pub more: u32,
    pub challenge: Box<[u8]>,
    /// The way in it expects.
    pub way: Box<str>,
}

impl Hello {
    pub fn read(packet: &[u8]) -> Result<Self, Error> {
        match packet.first() {
            Some(0xff) => return Err(failure(packet)),
            Some(10) => {}
            _ => {
                return Err(Error::Unexpected(
                    "a greeting that isn't MySQL's: is this its port?".into(),
                ));
            }
        }
        Self::parts(Reader(packet.get(1..).unwrap_or_default())).ok_or_else(garbled)
    }

    fn parts(mut packet: Reader<'_>) -> Option<Self> {
        let version = said(packet.until_zero());
        let id = packet.long()?;
        let first = packet.take(8)?;
        packet.byte()?;
        let low = u32::from(packet.short()?);
        packet.byte()?;
        packet.short()?;
        let can = low | (u32::from(packet.short()?) << 16);
        let length = usize::from(packet.byte()?);
        packet.take(6)?;
        let more = packet.long()?;
        // At least 13, a zero at the end that isn't part of it.
        let rest = packet.take(length.saturating_sub(8).max(13).min(packet.0.len()))?;
        let rest = rest.strip_suffix(&[0]).unwrap_or(rest);
        let way = said(packet.until_zero());
        Some(Self {
            version,
            id,
            // A server that is MySQL says so, and has nothing more.
            more: if can & can::LONG_PASSWORD == 0 {
                more
            } else {
                0
            },
            can,
            challenge: [first, rest].concat().into(),
            way,
        })
    }
}

/// What came of a statement that gives no rows, or of the end of those it
/// gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Done {
    pub rows: u64,
    pub in_transaction: bool,
    pub more_results: bool,
    pub warnings: u16,
}

/// What a statement's answer starts with.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    Done(Done),
    /// This many columns, then rows.
    Columns(usize),
}

pub fn start(packet: &[u8]) -> Result<Start, Error> {
    match packet.first() {
        Some(0x00) => done(packet).map(Start::Done),
        Some(0xff) => Err(failure(packet)),
        Some(0xfb) => Err(Error::Refused(
            "LOAD DATA LOCAL reads a file of this Mac for the server, which Sequelizer doesn't do: \
             import the file from the table's page"
                .into(),
        )),
        _ => Reader(packet)
            .sized()
            .and_then(|count| usize::try_from(count).ok())
            .map(Start::Columns)
            .ok_or_else(garbled),
    }
}

/// Whether the packet ends the rows: one can't start so unless its first
/// value is longer than a packet.
pub fn is_end(packet: &[u8]) -> bool {
    packet.first() == Some(&0xfe) && packet.len() < 0x00ff_ffff
}

pub fn done(packet: &[u8]) -> Result<Done, Error> {
    let read = || {
        let mut packet = Reader(packet.get(1..)?);
        let rows = packet.sized()?;
        packet.sized()?;
        let status = packet.short()?;
        Some(Done {
            rows,
            in_transaction: status & IN_TRANSACTION != 0,
            more_results: status & MORE_RESULTS != 0,
            warnings: packet.short()?,
        })
    };
    read().ok_or_else(garbled)
}

pub fn failure(packet: &[u8]) -> Error {
    let mut packet = Reader(packet.get(1..).unwrap_or_default());
    let code = packet.short().unwrap_or_default();
    let state = packet
        .0
        .strip_prefix(b"#")
        .and_then(|rest| rest.split_at_checked(5));
    let (state, message) = state.unwrap_or((b"HY000", packet.0));
    Error::Server {
        code,
        state: said(state),
        message: said(message),
        at: None,
    }
}

/// A result's column as the server describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: Box<str>,
    /// The database, table and column it is, where it is one.
    pub from: Option<(Box<str>, Box<str>, Box<str>)>,
    kind: u8,
    charset: u16,
    length: u32,
    flags: u16,
    is_json: bool,
}

impl Column {
    /// `says_more`: the server was asked for `MariaDB`'s own words too.
    pub fn read(packet: &[u8], says_more: bool) -> Result<Self, Error> {
        Self::parts(Reader(packet), says_more).ok_or_else(garbled)
    }

    fn parts(mut packet: Reader<'_>, says_more: bool) -> Option<Self> {
        packet.text()?;
        let database = said(packet.text()?);
        packet.text()?;
        let table = said(packet.text()?);
        let name = said(packet.text()?);
        let column = said(packet.text()?);
        let mut is_json = false;
        if says_more {
            let mut more = Reader(packet.text()?);
            while !more.0.is_empty() {
                let about = more.byte()?;
                // 1 is the format its values are in.
                is_json |= more.text()? == b"json" && about == 1;
            }
        }
        packet.sized()?;
        let charset = packet.short()?;
        let length = packet.long()?;
        let kind = packet.byte()?;
        let flags = packet.short()?;
        let has_table = !table.is_empty() && !column.is_empty();
        Some(Self {
            name,
            from: has_table.then_some((database, table, column)),
            kind,
            charset,
            length,
            flags,
            is_json: is_json || kind == 245,
        })
    }

    /// Its type, as the server's own statements say it.
    pub fn type_name(&self) -> Box<str> {
        const UNSIGNED: u16 = 32;
        const ENUM: u16 = 256;
        const SET: u16 = 2048;
        let bytes = self.charset == BINARY;
        let name = match self.kind {
            _ if self.is_json => "json",
            1 if self.length == 1 => "tinyint(1)",
            1 => "tinyint",
            2 => "smallint",
            3 => "int",
            4 => "float",
            5 => "double",
            6 => "null",
            7 => "timestamp",
            8 => "bigint",
            9 => "mediumint",
            10 | 14 => "date",
            11 => "time",
            12 => "datetime",
            13 => "year",
            16 => "bit",
            0 | 246 => "decimal",
            242 => "vector",
            255 => "geometry",
            _ if self.flags & ENUM != 0 => "enum",
            _ if self.flags & SET != 0 => "set",
            249..=252 if bytes => "blob",
            249..=252 => "text",
            254 if bytes => "binary",
            254 => "char",
            _ if bytes => "varbinary",
            _ => "varchar",
        };
        let is_number = matches!(self.kind, 0..=5 | 8 | 9 | 246);
        if is_number && self.flags & UNSIGNED != 0 {
            format!("{name} unsigned").into()
        } else {
            name.into()
        }
    }

    /// Its values are bytes and no text.
    const fn is_bytes(&self) -> bool {
        self.charset == BINARY && !self.is_json && matches!(self.kind, 15 | 242 | 249..=255)
    }

    /// A value as it is shown and copied. Bytes are written as SQL would
    /// have them, a bit field as its number.
    pub fn shown<'v>(&self, value: &'v [u8], spare: &'v mut String) -> &'v str {
        if self.kind == 16 {
            let number = value
                .iter()
                .fold(0_u64, |number, byte| (number << 8) | u64::from(*byte));
            *spare = number.to_string();
            return spare;
        }
        if self.is_bytes() {
            hex(value, spare);
            return spare;
        }
        if let Ok(text) = std::str::from_utf8(value) {
            text
        } else {
            *spare = String::from_utf8_lossy(value).into_owned();
            spare
        }
    }

    /// The same for a result people see. `database` is the connection's: a
    /// column of another's has a place of its own there.
    pub fn result(self, database: &str) -> ResultColumn {
        let type_name = self.type_name();
        ResultColumn {
            numeric: Family::of(&type_name) == Family::Number,
            type_name,
            from: self
                .from
                .filter(|(of, ..)| of.eq_ignore_ascii_case(database))
                .map(|(_, table, column)| place(&table, &column)),
            name: self.name,
        }
    }
}

/// `x'00ff'`.
fn hex(value: &[u8], out: &mut String) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digit = |at: u8| char::from(DIGITS.get(usize::from(at)).copied().unwrap_or(b'0'));
    out.clear();
    out.push_str("x'");
    out.extend(value.iter().flat_map(|b| [digit(b >> 4), digit(b & 15)]));
    out.push('\'');
}

/// What stands for a table's column: `MySQL` numbers neither, so each is a
/// sum of its name the server can work out too (`CRC32`).
pub fn place(table: &str, column: &str) -> Origin {
    let [_, _, a, b] = crc32(column.as_bytes()).to_be_bytes();
    (crc32(table.as_bytes()), i16::from_be_bytes([a, b]))
}

/// The same sum as the server's `CRC32`.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
            (sum >> 1) ^ if sum & 1 == 1 { 0xedb8_8320 } else { 0 }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(kind: u8, charset: u16, length: u32, flags: u16) -> Column {
        Column {
            name: "a".into(),
            from: None,
            kind,
            charset,
            length,
            flags,
            is_json: kind == 245,
        }
    }

    #[test]
    fn lengths_are_read_as_they_are_written() {
        for length in [0, 250, 251, 65_535, 65_536, 16_777_216] {
            let text = vec![b'a'; length];
            let mut out = Vec::new();
            put_text(&mut out, &text);
            let mut reader = Reader(&out);
            assert_eq!(reader.text().map(<[u8]>::len), Some(length));
            assert_eq!(reader.0.len(), 0);
        }
        // One that says more than there is.
        assert_eq!(Reader(&[0xfc, 0xff, 0xff, 1]).text(), None);
        assert_eq!(Reader(&[0xfe, 1]).sized(), None);
        assert_eq!(Reader(&[0xfb]).cell(), Some(Value::Null));
        assert_eq!(Reader(&[0]).cell(), Some(Value::Text(&[])));
    }

    #[test]
    fn a_broken_packet_is_an_error_and_no_panic() {
        let hello = [
            &[10][..],
            b"8.4.0\0",
            &[7, 0, 0, 0],
            b"12345678\0",
            &[0xff, 0xff, 45, 2, 0, 0xff, 0xdf, 21],
            &[0; 10],
            b"abcdefghijkl\0caching_sha2_password\0",
        ]
        .concat();
        let whole = Hello::read(&hello).unwrap();
        assert_eq!((&*whole.version, whole.id, whole.more), ("8.4.0", 7, 0));
        assert_eq!(&*whole.challenge, b"12345678abcdefghijkl");
        assert_eq!(&*whole.way, "caching_sha2_password");
        for cut in 0..50 {
            Hello::read(hello.get(..cut).unwrap()).ok();
            start(hello.get(..cut).unwrap()).ok();
            done(hello.get(..cut).unwrap()).ok();
            Column::read(hello.get(..cut).unwrap(), true).ok();
        }
        assert!(Hello::read(b"SSH-2.0-OpenSSH").is_err());
        assert!(Hello::read(b"").is_err());
    }

    #[test]
    fn what_went_wrong_is_in_the_servers_words() {
        let Error::Server {
            code,
            state,
            message,
            ..
        } = failure(b"\xff\x15\x04#28000Access denied")
        else {
            panic!("the server's");
        };
        assert_eq!((code, &*state, &*message), (1045, "28000", "Access denied"));
        // Before signing in it has no state.
        let early = failure(b"\xff\x10\x04Too many connections");
        assert_eq!(early.to_string(), "Too many connections");
    }

    #[test]
    fn values_are_shown_as_their_columns_say() {
        let shown = |column: &Column, value: &[u8]| {
            let mut spare = String::new();
            column.shown(value, &mut spare).to_owned()
        };
        assert_eq!(shown(&column(252, 45, 0, 0), "é".as_bytes()), "é");
        assert_eq!(shown(&column(252, 63, 0, 0), &[0, 255]), "x'00ff'");
        assert_eq!(shown(&column(16, 63, 9, 0), &[1, 1]), "257");
        assert_eq!(shown(&column(245, 63, 0, 0), b"{}"), "{}");
        // Numbers and times say they are bytes, and aren't.
        assert_eq!(shown(&column(3, 63, 0, 0), b"12"), "12");
        assert_eq!(shown(&column(253, 45, 0, 0), &[0xff]), "\u{fffd}");
        assert_eq!(&*column(8, 63, 20, 32).type_name(), "bigint unsigned");
        assert_eq!(&*column(1, 63, 1, 0).type_name(), "tinyint(1)");
        assert_eq!(&*column(254, 45, 40, 256).type_name(), "enum");
        assert_eq!(&*column(252, 63, 0, 0).type_name(), "blob");
    }

    #[test]
    fn a_name_has_the_servers_sum() {
        assert_eq!(crc32(b"MySQL"), 3_259_397_556);
        assert_eq!(crc32(b""), 0);
        assert_eq!(place("orders", "id").0, place("orders", "total").0);
        assert_ne!(place("orders", "id"), place("orders", "total"));
    }
}
