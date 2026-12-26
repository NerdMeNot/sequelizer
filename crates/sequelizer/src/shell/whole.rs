//! One cell's value, had whole where the page of rows it came with holds
//! only the start of it. A table's is read again by its row's key. So is a
//! query's, where the result has the key of the table the value is from;
//! any other is had by running the query again for that one row, which only
//! ever happens when the person presses for it.

use std::future::Future;
use std::sync::Arc;

use gpui::{App, SharedString};
use sequelizer_engine::Dialect;
use sequelizer_engine::result::{Origin, ResultColumn};

use super::Shell;
use crate::db::{Connection, Error, RowValue, TableSource};
use crate::grid::ResultGrid;

/// One cell of one of the window's results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CellAt {
    /// The tab's number, and which of its results.
    pub number: u32,
    pub index: usize,
    pub row: u64,
    pub column: usize,
}

/// What came of reading a value whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Whole {
    Is(Option<String>),
    /// Only running the query again would find it.
    AskAgain,
    /// It can't be had, and why.
    Gone(SharedString),
}

/// How the person wants it had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum How {
    /// By its row's key, or not at all.
    ByKey,
    /// By running the query again.
    Again,
}

/// A value as a page holds it, and whether that is only its start.
type Held = Option<(Box<str>, bool)>;

/// A row of a query's result as its page holds it, and the query.
struct HeldRow {
    sql: Box<str>,
    dialect: Dialect,
    columns: Vec<(Box<str>, Option<Origin>)>,
    cells: Vec<Held>,
    at: usize,
}

impl HeldRow {
    fn of(grid: &ResultGrid, dialect: Dialect, row: u64, at: usize) -> Option<Self> {
        let columns: &[ResultColumn] = grid.columns()?;
        Some(Self {
            // The read's own copies: the grid may page past the row.
            sql: grid.asked()?.into(),
            dialect,
            columns: columns.iter().map(|c| (c.name.clone(), c.from)).collect(),
            cells: (0..columns.len())
                .map(|at| {
                    let (value, cut) = grid.cell(row, at)?;
                    Some(value.map(|value| (Box::from(value), cut)))
                })
                .collect::<Option<_>>()?,
            at,
        })
    }

    /// The start of the value wanted.
    fn start(&self) -> &str {
        match self.cells.get(self.at) {
            Some(Some((text, _))) => text,
            _ => "",
        }
    }

    /// Whether `row`, whose values are whole, is this one.
    fn is(&self, row: &[Option<&str>]) -> bool {
        row.len() == self.cells.len()
            && row
                .iter()
                .zip(&self.cells)
                .all(|(whole, held)| match (whole, held) {
                    (None, None) => true,
                    (Some(whole), Some((start, true))) => whole.starts_with(&**start),
                    (Some(whole), Some((held, false))) => **whole == **held,
                    _ => false,
                })
    }

    /// By the key of the table it is from: `None` where the result hasn't
    /// got it, or has a table twice, whose rows can't be told apart.
    async fn by_key(&self, connection: &Connection) -> Result<Option<RowValue>, Error> {
        let Some(from) = self.columns.get(self.at).and_then(|(_, from)| *from) else {
            return Ok(None);
        };
        let origins: Vec<Origin> = self
            .columns
            .iter()
            .filter_map(|(_, origin)| *origin)
            .filter(|origin| origin.0 == from.0)
            .collect();
        let named = connection.origins(&origins).await?;
        let Some((_, table, column)) = named.iter().find(|(origin, ..)| *origin == from) else {
            return Ok(None);
        };
        if !sequelizer_sql::reads_once(self.dialect, &self.sql, &table.table) {
            return Ok(None);
        }
        let read = connection.table(&table.schema, &table.table).await?;
        let Some(source) = read.as_ref().and_then(crate::db::TableRead::source) else {
            return Ok(None);
        };
        let key: Option<Box<[Box<str>]>> = source
            .key
            .columns
            .iter()
            .map(|part| {
                let (origin, ..) = named.iter().find(|(_, _, name)| *name == part.name)?;
                let at = self.columns.iter().position(|(_, o)| *o == Some(*origin))?;
                match self.cells.get(at)? {
                    // The key's own copy, sent with the request.
                    Some((text, false)) => Some(text.clone()),
                    _ => None,
                }
            })
            .collect();
        let Some(key) = key else { return Ok(None) };
        let value = connection.row_value(&Arc::new(source), key, column).await?;
        // The row may have changed since: what was shown is what is read on.
        Ok(match value {
            RowValue::Text(text) if !text.starts_with(self.start()) => Some(RowValue::Gone),
            value => Some(value),
        })
    }

    /// By running the query again for the rows that start as this does.
    async fn again(&self, connection: &Connection) -> Result<Whole, Error> {
        let sql = sequelizer_sql::rows_starting(
            self.dialect,
            &self.sql,
            self.columns.len(),
            self.at,
            self.start(),
        );
        let (mut parts, read) = connection.read_whole(&sql);
        let found = async {
            let mut found: Option<String> = None;
            while let Some(part) = parts.recv().await {
                let values = part
                    .rows()
                    .filter(|row| self.is(row))
                    .filter_map(|row| row.get(self.at).copied().flatten().map(str::to_owned));
                for value in values {
                    if found.as_ref().is_some_and(|found| *found != value) {
                        return Whole::Gone(
                            "Several rows start the same way, and nothing else here tells \
                             them apart. Add their key to the query."
                                .into(),
                        );
                    }
                    found = Some(value);
                }
            }
            found.map_or_else(
                || Whole::Gone("The query no longer gives this row.".into()),
                |value| Whole::Is(Some(value)),
            )
        };
        let (read, found) = tokio::join!(read, found);
        read.map(|_| found)
    }
}

impl From<RowValue> for Whole {
    fn from(value: RowValue) -> Self {
        match value {
            RowValue::Text(text) => Self::Is(Some(text)),
            RowValue::Null => Self::Is(None),
            RowValue::Gone => {
                Self::Gone("The row was changed or deleted since it was read.".into())
            }
        }
    }
}

/// Where the value is read from.
enum Reads {
    Table(Arc<TableSource>, Box<[Box<str>]>, Box<str>),
    Query(HeldRow),
}

impl Shell {
    /// Reads a cell's value whole; `None` where the cell isn't held.
    pub(super) fn whole_cell(
        &self,
        at: CellAt,
        how: How,
        cx: &App,
    ) -> Option<impl Future<Output = Whole> + 'static> {
        let tab = self.tabs.iter().find(|tab| tab.number == at.number)?;
        let grid = tab.grid(at.index)?.read(cx);
        let from = match (grid.table(), grid.row_key(at.row)) {
            (Some(table), Some(key)) => {
                // The request's own copy of the name.
                let column = grid.columns()?.get(at.column)?.name.clone();
                Reads::Table(Arc::clone(table), key, column)
            }
            _ => Reads::Query(HeldRow::of(grid, self.source.dialect, at.row, at.column)?),
        };
        // A handle: a queue reference.
        let connection = self.link.connection().cloned();
        Some(async move {
            let Some(connection) = connection else {
                return Whole::Gone("Not connected.".into());
            };
            let read = match (from, how) {
                (Reads::Table(table, key, column), _) => {
                    let value = connection.row_value(&table, key, &column).await;
                    value.map(Whole::from)
                }
                (Reads::Query(row), How::ByKey) => {
                    let value = row.by_key(&connection).await;
                    value.map(|value| value.map_or(Whole::AskAgain, Whole::from))
                }
                (Reads::Query(row), How::Again) => row.again(&connection).await,
            };
            read.unwrap_or_else(|error| Whole::Gone(error.to_string().into()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::HeldRow;
    use sequelizer_engine::Dialect;

    #[test]
    fn a_row_is_told_by_all_it_shows() {
        let row = HeldRow {
            sql: "SELECT 1".into(),
            dialect: Dialect::Postgres,
            columns: vec![
                ("id".into(), None),
                ("note".into(), None),
                ("by".into(), None),
            ],
            cells: vec![Some(("7".into(), false)), Some(("long".into(), true)), None],
            at: 1,
        };
        assert!(row.is(&[Some("7"), Some("long and more"), None]));
        assert!(!row.is(&[Some("70"), Some("long and more"), None]));
        assert!(!row.is(&[Some("7"), Some("lon"), None]));
        assert!(!row.is(&[Some("7"), Some("long and more"), Some("")]));
        assert!(!row.is(&[Some("7"), Some("long and more")]));
    }
}
