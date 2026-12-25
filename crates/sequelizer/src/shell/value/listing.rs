//! Where a filter's list is read from: the tables its tiles or its
//! question read, so each value is counted as they would count it, held to
//! what the other filters hold; and what each value is called, where the
//! column points at things with names. Nothing is read here: it says the
//! SQL.

use gpui::WeakEntity;
use sequelizer_context::{Name, Table};
use sequelizer_engine::chart::Look;
use sequelizer_engine::dashboard::{Fed, Fills, Shown};
use sequelizer_engine::question::{Asks, Blank};
use sequelizer_sql::blanks::Reads;
use sequelizer_sql::listed::{Things, counted, listed, things};

use crate::editor::Source;
use crate::shell::dashboards::hears::{Heard, heard, reach};
use crate::shell::questions::reader::Reader;
use crate::shell::questions::sheet::{Sheet, Value, source_in};
use crate::shell::questions::today;

/// The most values listed at once; the rest are found by typing.
pub(super) const MOST: u32 = 200;
/// The most rows counted each time a list opens, and on a protected
/// environment, where people wait on the same server.
const COUNTED: u64 = 1_000_000;
const COUNTED_GENTLY: u64 = 100_000;

/// Another filter of the same page, what it holds, and the columns of
/// times it was told of, where it is a day.
pub(in crate::shell) struct Other<'a> {
    pub filter: &'a Blank,
    pub value: Value,
    pub times: Vec<&'a str>,
}

/// A list ready to be read.
pub(in crate::shell) struct Listing {
    reader: WeakEntity<Reader>,
    source: Source,
    table: Name,
    column: Box<str>,
    counted: Option<String>,
    /// The other filters its counts are held to, as people see them.
    by: Vec<Box<str>>,
}

impl Listing {
    /// The list of `blank`'s values, counted in what `reads` read. `None`
    /// where only typing or the server's statistics can say them.
    pub(in crate::shell) fn new(
        blank: &Blank,
        reads: &[Vec<Reads<'_>>],
        others: &[Other<'_>],
        source: &Source,
        (reader, gently): (WeakEntity<Reader>, bool),
    ) -> Option<Self> {
        let from = blank.from.as_deref()?;
        let most = if gently { COUNTED_GENTLY } else { COUNTED };
        let few = |table: &Table| table.row_estimate.is_some_and(|rows| rows <= most);
        // Where the page's own rows have it; else its own table.
        let read = reads.iter().find_map(|reads| {
            let reach = reach(reads, &source.catalog, from, false)?;
            let read = reads.iter().find(|read| read.handle == reach.handle)?;
            // The list's own copy of the name.
            reach
                .through
                .is_none()
                .then_some((read.table, reach.col.name))
        });
        let (table, column) = if let Some(found) = read {
            found
        } else {
            let (name, column) = source_in(&source.catalog, from)?;
            (source.catalog.get(&name)?, column)
        };
        let (counted, by) = few(table)
            .then(|| narrowed(table, &column, others, source))
            .flatten()
            .unzip();
        let this = Self {
            reader,
            table: table.name.clone(), // the catalog may be read again
            column,
            counted,
            by: by.unwrap_or_default(),
            source: source.clone(), // the catalog itself is shared
        };
        this.sql("").is_some().then_some(this)
    }

    /// What each value is, where they are few enough to look through.
    fn things(&self) -> Option<Things<'_>> {
        let catalog = &self.source.catalog;
        let things = things(catalog, catalog.get(&self.table)?, &self.column)?;
        let rows = catalog.get(things.table)?.row_estimate;
        rows.is_some_and(|rows| rows <= COUNTED).then_some(things)
    }

    /// The values that hold what is typed, one past the most listed so a
    /// cut list is known for one.
    pub(super) fn sql(&self, typed: &str) -> Option<String> {
        listed(
            self.source.dialect,
            (&self.table, &self.column),
            self.things(),
            (self.counted.as_deref(), !self.by.is_empty()),
            typed,
            MOST + 1,
        )
    }

    pub(super) const fn counts(&self) -> bool {
        self.counted.is_some()
    }

    pub(super) const fn reader(&self) -> &WeakEntity<Reader> {
        &self.reader
    }

    /// "Counted with Origin and Month as they are."
    pub(super) fn said(&self) -> Option<String> {
        match self.by.as_slice() {
            [] => None,
            [one] => Some(format!("Counted with {one} as it is.")),
            [most @ .., last] => Some(format!(
                "Counted with {} and {last} as they are.",
                most.join(", ")
            )),
        }
    }
}

/// The rows each value of `column` has, held to what `others` hold where
/// `table` hears them, and which those were.
fn narrowed(
    table: &Table,
    column: &str,
    others: &[Other<'_>],
    source: &Source,
) -> Option<(String, Vec<Box<str>>)> {
    let asks = Asks {
        sql: counted(source.dialect, &table.name, column).into(),
        ..Asks::default()
    };
    let mut sheet = Sheet::new(asks, Look::default());
    let mut by = Vec::new();
    for other in others.iter().filter(|other| other.value != Value::Any) {
        let time = other.times.iter().find(|time| {
            source_in(&source.catalog, time).is_some_and(|(name, _)| name == table.name)
        });
        let shown = Shown {
            fills: time
                .map(|time| Fills {
                    filter: other.filter.name.clone(),
                    onto: Some(Fed::Column((*time).into())),
                })
                .into_iter()
                .collect(),
            ..Shown::default()
        };
        let Some(Heard::Column(reach)) = heard(other.filter, &shown, &sheet.asks, source) else {
            continue;
        };
        // The list holds its rows to its own copy of the value.
        let value = other.value.clone();
        if sheet.held_to(source.dialect, reach, other.filter, value, today()) {
            by.push(other.filter.called.clone());
        }
    }
    let sql = sheet.sql(source.dialect, today()).ok()?;
    Some((sql, by))
}

#[cfg(test)]
#[path = "listing_tests.rs"]
mod tests;
