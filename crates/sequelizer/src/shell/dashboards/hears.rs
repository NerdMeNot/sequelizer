//! What a dashboard's filter does on a tile: fills in a blank of its
//! question, or holds its rows on a column they have. A person's word goes
//! first, then a blank of the filter's name, then the column its list is
//! from, or any that holds the same key: a filter on airlines reaches
//! every question about flights without being told. Nothing is drawn or
//! read here.

use sequelizer_context::{Catalog, Name, Table};
use sequelizer_engine::dashboard::{Fed, Shown};
use sequelizer_engine::filter::Family;
use sequelizer_engine::question::{Accepts, Asks, Blank, Col, Joined};
use sequelizer_sql::behind::Behind;
use sequelizer_sql::blanks::{self, Reads};

use crate::editor::Source;
use crate::shell::questions::sheet::{Reach, source_in, source_of};

/// Where a filter's value goes on a tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) enum Heard<'a> {
    Blank(&'a Blank),
    Column(Reach),
}

impl Heard<'_> {
    /// `:since`, `origin`, "`paid_at`, up to then".
    pub(in crate::shell) fn said(&self) -> String {
        match self {
            Self::Blank(blank) => format!(":{}", blank.name),
            Self::Column(reach) if reach.until => format!("{}, up to then", reach.col.name),
            Self::Column(reach) => match &reach.through {
                Some(join) => format!("{}.{}", join.table, reach.col.name),
                None => reach.col.name.to_string(),
            },
        }
    }
}

/// What `filter` does on a tile that shows `shown`, which asks `asks`.
pub(in crate::shell) fn heard<'a>(
    filter: &Blank,
    shown: &Shown,
    asks: &'a Asks,
    source: &Source,
) -> Option<Heard<'a>> {
    if let Some(blank) = shown.filled(filter, &asks.blanks) {
        return Some(Heard::Blank(blank));
    }
    let (column, until) = match shown.told(&filter.name) {
        Some(Some(Fed::Column(column))) => (column, false),
        Some(Some(Fed::Until(column))) => (column, true),
        Some(_) => return None,
        None => (filter.from.as_ref()?, false),
    };
    let reads = read_by(asks, source);
    reach(&reads, &source.catalog, column, until).map(Heard::Column)
}

/// The tables a question's rows are from, where a condition can be added.
pub(in crate::shell) fn read_by<'c>(asks: &Asks, source: &'c Source) -> Vec<Reads<'c>> {
    let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
    if blanks::narrowed(source.dialect, &asks.sql, "TRUE").is_none() {
        return Vec::new();
    }
    blanks::reads(source.dialect, &asks.sql, &source.catalog, &path)
}

/// The way from what a query reads to `column`: its own, one that holds
/// the same key, or one a single reference away.
pub(in crate::shell) fn reach(
    reads: &[Reads<'_>],
    catalog: &Catalog,
    column: &str,
    until: bool,
) -> Option<Reach> {
    let (name, column) = source_in(catalog, column)?;
    let table = catalog.get(&name)?;
    let to = |read: &Reads<'_>, through: Option<Joined>, table: &Table, column: &str| {
        let column = table.columns.iter().find(|known| *known.name == *column)?;
        // A question's own words for it: the catalog may be read again.
        Some(Reach {
            handle: read.handle.clone(),
            through,
            col: Col {
                table: 0,
                name: column.name.clone(),
                type_name: column.type_name.clone(),
            },
            until,
        })
    };
    let itself = reads.iter().find(|read| read.table.name == name);
    if let Some(read) = itself {
        return to(read, None, read.table, &column);
    }
    let wanted = key_of(table, &column);
    let same = reads.iter().find_map(|read| {
        let mut columns = read.table.columns.iter();
        let found = columns.find(|known| key_of(read.table, &known.name) == wanted)?;
        Some((read, &found.name))
    });
    if let Some((read, column)) = same {
        return to(read, None, read.table, column);
    }
    let mut ways = reads.iter().flat_map(|read| {
        let references = read.table.references.iter();
        let there = references.filter(|reference| reference.target == name);
        there.map(move |reference| (read, reference))
    });
    let (read, reference) = ways.next()?;
    if ways.next().is_some() {
        // Billed there or sent there: only a person knows which.
        return None;
    }
    let join = Joined {
        columns: reference.columns.to_vec(),
        schema: name.schema.clone(),
        table: name.table.clone(),
        target_columns: reference.target_columns.to_vec(),
    };
    to(read, Some(join), table, &column)
}

/// The column whose values `column` holds: the one it points at, or
/// itself.
fn key_of<'t>(table: &'t Table, column: &'t str) -> (&'t Name, &'t str) {
    let pointed = table.references.iter().find_map(|reference| {
        match (&*reference.columns, &*reference.target_columns) {
            ([here], [there]) if **here == *column => Some((&reference.target, &**there)),
            _ => None,
        }
    });
    pointed.unwrap_or((&table.name, column))
}

/// The column whose values `source`'s are, where it points at one.
pub(super) fn same_as(catalog: &Catalog, source: &str) -> Option<String> {
    let (name, column) = source_in(catalog, source)?;
    let (table, column) = key_of(catalog.get(&name)?, &column);
    Some(source_of(table, column))
}

/// The column of times a question's answer is gathered by.
pub(super) fn time_of(asks: &Asks, source: &Source) -> Option<Box<str>> {
    let reads = read_by(asks, source);
    let behind = Behind::of(source.dialect, &asks.sql)?;
    let (read, column) = behind.shown.iter().enumerate().find_map(|(at, shown)| {
        behind.step(at)?;
        behind.column(at, shown.name.as_deref().unwrap_or_default(), &reads)
    })?;
    Some(source_of(&read.table.name, &column.name).into())
}

/// A column a new filter could be on, and how many tiles would hear it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Could {
    pub source: Box<str>,
    pub name: Box<str>,
    pub table: Box<str>,
    pub family: Family,
    pub tiles: usize,
}

/// The columns of the tables the tiles read, those most tiles hear first,
/// names before times and numbers.
pub(super) fn could_be_on(tiles: &[Vec<Reads<'_>>], catalog: &Catalog) -> Vec<Could> {
    let mut tables: Vec<&Table> = Vec::new();
    for read in tiles.iter().flatten() {
        if !tables.iter().any(|known| known.name == read.table.name) {
            tables.push(read.table);
        }
    }
    let columns = tables
        .iter()
        .flat_map(|table| table.columns.iter().map(|column| (*table, column)));
    let mut could: Vec<Could> = columns
        .filter(|(_, column)| Family::of(&column.type_name) != Family::Json)
        .map(|(table, column)| {
            let source: Box<str> = source_of(&table.name, &column.name).into();
            let family = Family::of(&column.type_name);
            let hears = |reads: &&Vec<Reads<'_>>| {
                // A day is told of each tile's own times.
                let own = reads.iter().any(|read| read.table.name == table.name);
                own || (family != Family::Time && reach(reads, catalog, &source, false).is_some())
            };
            Could {
                tiles: tiles.iter().filter(hears).count(),
                source,
                name: column.name.clone(),
                table: table.name.table.clone(),
                family,
            }
        })
        .collect();
    could.sort_by_key(|could| {
        let kind = match could.family {
            Family::Text | Family::Boolean | Family::Other => 0,
            Family::Time => 1,
            Family::Number | Family::Json => 2,
        };
        (std::cmp::Reverse(could.tiles), kind)
    });
    could
}

/// A new filter on `could`: a day for a time, else a list of its values.
pub(super) fn filter_on(could: &Could) -> Blank {
    let time = could.family == Family::Time;
    Blank {
        accepts: if time { Accepts::Date } else { Accepts::List },
        from: (!time).then(|| could.source.clone()),
        many: !time,
        may_be_empty: true,
        ..Blank::named(&could.name)
    }
}

#[cfg(test)]
#[path = "hears_tests.rs"]
mod tests;
