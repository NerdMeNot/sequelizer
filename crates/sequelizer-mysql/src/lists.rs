//! Several short reads of the server's own lists in one trip: the protocol
//! answers one statement at a time, so they are one, each row saying which
//! it is of.

use crate::Result;
use crate::line::{Line, Row};
use crate::sql::literal;

/// One read: its columns, and all after them.
pub struct Part<'a> {
    pub columns: &'a [&'a str],
    pub from: String,
}

impl<'a> Part<'a> {
    pub const fn new(columns: &'a [&'a str], from: String) -> Self {
        Self { columns, from }
    }
}

/// Each part's rows, whole values as text, in no order.
pub fn together(line: &Line, parts: &[Part<'_>]) -> Result<Vec<Vec<Row>>> {
    let width = parts
        .iter()
        .map(|part| part.columns.len())
        .max()
        .unwrap_or(0);
    let selects: Vec<String> = parts
        .iter()
        .enumerate()
        .map(|(at, part)| {
            let columns = part
                .columns
                .iter()
                // The lists keep their words in more than one collation.
                .map(|column| format!("CONVERT({column} USING utf8mb4)"))
                .chain(std::iter::repeat_n(
                    "NULL".to_owned(),
                    width - part.columns.len(),
                ));
            let columns: Vec<String> = columns.collect();
            format!("SELECT {at}, {} {}", columns.join(", "), part.from)
        })
        .collect();
    let mut read: Vec<Vec<Row>> = parts.iter().map(|_| Vec::new()).collect();
    for row in line.rows(&selects.join("\nUNION ALL "))? {
        let mut row = row.into_vec();
        let of = row
            .first()
            .and_then(|of| of.as_deref()?.parse::<usize>().ok());
        row.remove(0);
        if let Some(rows) = of.and_then(|of| read.get_mut(of)) {
            rows.push(row.into());
        }
    }
    Ok(read)
}

pub fn text(row: &Row, at: usize) -> &str {
    row.get(at).and_then(Option::as_deref).unwrap_or_default()
}

pub fn owned(row: &Row, at: usize) -> Option<Box<str>> {
    // What was read is let go of; this is kept.
    row.get(at)?.clone()
}

pub fn number<T: std::str::FromStr>(row: &Row, at: usize) -> Option<T> {
    row.get(at)?.as_deref()?.parse().ok()
}

/// Puts rows in the order of a number in them.
pub fn by_number(rows: &mut [Row], at: usize) {
    rows.sort_by_key(|row| number::<u64>(row, at));
}

/// `TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'orders'`.
pub fn of_table(table: &str) -> String {
    format!(
        "TABLE_SCHEMA = DATABASE() AND TABLE_NAME = {}",
        literal(table)
    )
}
