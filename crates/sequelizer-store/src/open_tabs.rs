//! The tabs a saved connection's window had open, kept so it opens where
//! it was left: each query's text (run or not), each object's name, and
//! which was in front. Never rows. Only on this Mac.

use rusqlite::params;
use sequelizer_engine::ObjectKind;

use crate::{Error, Result, Store};

/// A window's tabs, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeftOff {
    pub tabs: Vec<KeptTab>,
    /// The one in front, by its place in `tabs`.
    pub active: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptTab {
    /// The database's own page.
    Page,
    /// A table, or another object with a screen of its own.
    Object {
        schema: Box<str>,
        name: Box<str>,
        kind: ObjectKind,
    },
    Query(KeptQuery),
}

/// A query tab.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptQuery {
    pub sql: Box<str>,
    /// Where the cursor was, a byte offset in `sql`.
    pub cursor: usize,
    /// Its number, "Query 2", for a tab without a title.
    pub number: u32,
    pub title: Option<Box<str>>,
    /// What it is called by the tables it read last, without a title.
    pub reads: Option<Box<str>>,
    /// The saved SQL it holds.
    pub saved: Option<i64>,
    /// The file it is, instead.
    pub file: Option<Box<str>>,
    /// What tells its text as it was last kept from any other.
    pub mark: Option<i64>,
    /// The environment it was carried from, while its first run on a
    /// protected one still waits for the database's name.
    pub carried: Option<Box<str>>,
}

const PAGE: &str = "page";
const QUERY: &str = "query";

impl Store {
    /// Keeps `left` as the tabs of saved connection `connection`'s window,
    /// in place of those kept before.
    pub fn keep_tabs(&mut self, connection: i64, left: &LeftOff) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM open_tab WHERE connection = ?1", [connection])?;
        {
            let mut add = tx.prepare(
                "INSERT INTO open_tab
                   (connection, position, active, kind, schema, title, sql, cursor, number, saved, carried,
                    reads, file, mark)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?;
            let blank = KeptQuery::default();
            for (position, tab) in left.tabs.iter().enumerate() {
                let (kind, schema, title, query) = match tab {
                    KeptTab::Page => (PAGE, "", None, &blank),
                    KeptTab::Object { schema, name, kind } => {
                        (kind.key(), &**schema, Some(&**name), &blank)
                    }
                    KeptTab::Query(query) => (QUERY, "", query.title.as_deref(), query),
                };
                add.execute(params![
                    connection,
                    whole(position)?,
                    position == left.active,
                    kind,
                    schema,
                    title,
                    query.sql,
                    whole(query.cursor)?,
                    query.number,
                    query.saved,
                    query.carried,
                    query.reads,
                    query.file,
                    query.mark,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The tabs kept for saved connection `connection`; none before its
    /// window was first left. A kind this version doesn't know is left out.
    pub fn left_off(&self, connection: i64) -> Result<LeftOff> {
        let mut read = self.db.prepare(
            "SELECT kind, schema, title, sql, cursor, number, saved, carried, active, reads, file, mark
             FROM open_tab WHERE connection = ?1 ORDER BY position",
        )?;
        let mut rows = read.query([connection])?;
        let mut left = LeftOff::default();
        while let Some(row) = rows.next()? {
            let kind: Box<str> = row.get(0)?;
            let title: Option<Box<str>> = row.get(2)?;
            let tab = match &*kind {
                PAGE => KeptTab::Page,
                QUERY => KeptTab::Query(KeptQuery {
                    sql: row.get(3)?,
                    // Past the end is the end, where the editor puts it.
                    cursor: usize::try_from(row.get::<_, i64>(4)?).unwrap_or_default(),
                    number: row.get(5)?,
                    title,
                    reads: row.get(9)?,
                    saved: row.get(6)?,
                    file: row.get(10)?,
                    mark: row.get(11)?,
                    carried: row.get(7)?,
                }),
                other => match (ObjectKind::from_key(other), title) {
                    (Some(kind), Some(name)) => KeptTab::Object {
                        schema: row.get(1)?,
                        name,
                        kind,
                    },
                    _ => continue,
                },
            };
            if row.get(8)? {
                left.active = left.tabs.len();
            }
            left.tabs.push(tab);
        }
        Ok(left)
    }
}

fn whole(n: usize) -> Result<i64> {
    i64::try_from(n).map_err(|_| Error::Unreadable("a number larger than SQLite can store".into()))
}
