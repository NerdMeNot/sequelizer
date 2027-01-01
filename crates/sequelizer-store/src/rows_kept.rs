//! The rows on an answer's card, kept with its conversation so the chart
//! is there when it is opened again. They stay on this Mac, go with the
//! conversation when it is forgotten, and are never told to a model. What
//! they take is bounded: one answer up to [`MOST_BYTES`], and the newest
//! [`ANSWERS`] answers.

use rusqlite::{Connection, OptionalExtension as _, Transaction, params};
use sequelizer_engine::chart::Row;

use crate::{Error, Result, stored};

/// The most one answer's cells may take: two thousand rows of a dozen
/// short columns. Past it only its query is kept, to be read again.
const MOST_BYTES: usize = 1 << 20;
/// How many answers keep their rows, the newest.
const ANSWERS: i64 = 500;
/// The length written for a NULL.
const NULL: u32 = u32::MAX;

/// Rows as they were read, packed once: the cells one after another, each
/// after its length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRows {
    columns: Box<[u8]>,
    cells: Box<[u8]>,
    withheld: Box<[u8]>,
    before: Box<[u8]>,
    /// The query has more rows than these.
    pub more: bool,
    /// The person ran it, not the AI.
    pub by_you: bool,
    pub ms: u64,
    /// They were read again since the answer's words were written, and
    /// say something else.
    pub moved_on: bool,
}

impl ThreadRows {
    /// Packs `rows`; `None` where they take too much to keep.
    #[must_use]
    pub fn pack(columns: &[Box<str>], rows: &[Row], withheld: &[Box<str>]) -> Option<Self> {
        let names = |names: &[Box<str>]| packed(names.iter().map(|name| Some(&**name)));
        let cells = rows.iter().flat_map(|row| row.iter().map(Option::as_deref));
        Some(Self {
            columns: names(columns)?,
            cells: packed(cells)?,
            withheld: names(withheld)?,
            before: Box::default(),
            more: false,
            by_you: false,
            ms: 0,
            moved_on: false,
        })
    }

    #[must_use]
    pub fn columns(&self) -> Vec<Box<str>> {
        Cells(&self.columns).flatten().map(Box::from).collect()
    }

    /// The columns held back as personal.
    #[must_use]
    pub fn withheld(&self) -> Vec<Box<str>> {
        Cells(&self.withheld).flatten().map(Box::from).collect()
    }

    /// With the same figures for the period before, as the app words them.
    #[must_use]
    pub fn with_before(self, before: &[Option<Box<str>>]) -> Self {
        Self {
            before: packed(before.iter().map(Option::as_deref)).unwrap_or_default(),
            ..self
        }
    }

    #[must_use]
    pub fn before(&self) -> Vec<Option<Box<str>>> {
        Cells(&self.before)
            .map(|cell| cell.map(Box::from))
            .collect()
    }

    #[must_use]
    pub fn rows(&self) -> Vec<Row> {
        let wide = Cells(&self.columns).count();
        let mut cells = Cells(&self.cells).map(|cell| cell.map(Box::from));
        let mut rows = Vec::new();
        loop {
            let row: Row = cells.by_ref().take(wide).collect();
            // A file cut short ends at its last whole row.
            if wide == 0 || row.len() < wide {
                return rows;
            }
            rows.push(row);
        }
    }
}

fn packed<'c>(cells: impl Iterator<Item = Option<&'c str>>) -> Option<Box<[u8]>> {
    let mut bytes = Vec::new();
    for cell in cells {
        let text = cell.unwrap_or_default();
        let long = match cell {
            Some(text) => u32::try_from(text.len())
                .ok()
                .filter(|long| *long != NULL)?,
            None => NULL,
        };
        if bytes.len() + size_of::<u32>() + text.len() > MOST_BYTES {
            return None;
        }
        bytes.extend_from_slice(&long.to_le_bytes());
        bytes.extend_from_slice(text.as_bytes());
    }
    Some(bytes.into())
}

/// Packed cells, read one after another; what can't be read ends them.
struct Cells<'b>(&'b [u8]);

impl<'b> Iterator for Cells<'b> {
    type Item = Option<&'b str>;

    fn next(&mut self) -> Option<Self::Item> {
        let (long, rest) = self.0.split_first_chunk()?;
        let long = u32::from_le_bytes(*long);
        if long == NULL {
            self.0 = rest;
            return Some(None);
        }
        let (cell, rest) = rest.split_at_checked(usize::try_from(long).ok()?)?;
        self.0 = rest;
        Some(Some(std::str::from_utf8(cell).ok()?))
    }
}

/// Puts `rows` with turn `turn`, in the place of those it had.
pub(crate) fn put(tx: &Transaction<'_>, turn: i64, rows: Option<&ThreadRows>) -> Result<()> {
    let Some(rows) = rows else {
        tx.prepare("DELETE FROM thread_rows WHERE turn = ?1")?
            .execute([turn])?;
        return Ok(());
    };
    tx.prepare(
        "INSERT OR REPLACE INTO thread_rows (turn, columns, cells, withheld, before, more, by_you, ms, moved_on)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![
        turn,
        rows.columns,
        rows.cells,
        rows.withheld,
        rows.before,
        rows.more,
        rows.by_you,
        stored(rows.ms),
        rows.moved_on,
    ])?;
    tx.prepare(
        "DELETE FROM thread_rows WHERE turn <=
           (SELECT turn FROM thread_rows ORDER BY turn DESC LIMIT 1 OFFSET ?1)",
    )?
    .execute([ANSWERS])?;
    Ok(())
}

/// The rows kept with turn `turn`.
pub(crate) fn of(db: &Connection, turn: i64) -> Result<Option<ThreadRows>> {
    let found = db
        .prepare(
            "SELECT columns, cells, withheld, before, more, by_you, ms, moved_on
             FROM thread_rows WHERE turn = ?1",
        )?
        .query_row([turn], |r| {
            Ok(ThreadRows {
                columns: r.get::<_, Vec<u8>>(0)?.into(),
                cells: r.get::<_, Vec<u8>>(1)?.into(),
                withheld: r.get::<_, Vec<u8>>(2)?.into(),
                before: r.get::<_, Vec<u8>>(3)?.into(),
                more: r.get(4)?,
                by_you: r.get(5)?,
                ms: u64::try_from(r.get::<_, i64>(6)?).unwrap_or_default(),
                moved_on: r.get(7)?,
            })
        })
        .optional();
    found.map_err(Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(cells: &[&[Option<&str>]]) -> Vec<Row> {
        cells
            .iter()
            .map(|row| row.iter().map(|cell| cell.map(Box::from)).collect())
            .collect()
    }

    #[test]
    fn rows_come_back_as_they_were_read() {
        let columns: [Box<str>; 2] = ["reason".into(), "refunds".into()];
        let read = rows(&[
            &[Some("vergessen — ü"), Some("12")],
            &[None, Some("")],
            &[Some("a\n\"b\"\0"), None],
        ]);
        let kept = ThreadRows::pack(&columns, &read, &["email".into()]).unwrap();
        assert_eq!(kept.columns(), columns);
        assert_eq!(kept.rows(), read);
        assert_eq!(kept.withheld(), ["email".into()]);
        assert_eq!(kept.before(), []);
        let before = [Some("May".into()), None];
        assert_eq!(kept.with_before(&before).before(), before);
        let none = ThreadRows::pack(&columns, &[], &[]).unwrap();
        assert_eq!((none.rows().len(), none.columns().len()), (0, 2));
        assert_eq!(ThreadRows::pack(&[], &[], &[]).unwrap().rows().len(), 0);
    }

    #[test]
    fn what_takes_too_much_is_not_kept_and_what_is_broken_ends() {
        let long = "x".repeat(MOST_BYTES);
        assert_eq!(
            ThreadRows::pack(&["doc".into()], &rows(&[&[Some(&long)]]), &[]),
            None
        );
        let whole = ThreadRows::pack(
            &["n".into(), "m".into()],
            &rows(&[&[Some("1"), Some("2")], &[Some("3"), Some("4")]]),
            &[],
        )
        .unwrap();
        for cut in 0..whole.cells.len() {
            let broken = ThreadRows {
                cells: whole.cells[..cut].into(),
                ..whole.clone()
            };
            assert!(broken.rows().len() < 2, "{cut}");
        }
    }

    #[test]
    fn only_the_newest_answers_keep_their_rows() {
        let mut db = Connection::open_in_memory().unwrap();
        crate::schema::migrate(&mut db).unwrap();
        db.execute_batch(
            "INSERT INTO thread (id, connection, database, title, started_at) VALUES (1, 'c', 'd', 't', 0);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 503)
             INSERT INTO thread_turn (id, thread, question, answer, model) SELECT i, 1, 'q', 'a', 'm' FROM n;",
        )
        .unwrap();
        let kept = ThreadRows::pack(&["n".into()], &rows(&[&[Some("1")]]), &[]).unwrap();
        let tx = db.transaction().unwrap();
        for turn in 1..=503 {
            put(&tx, turn, Some(&kept)).unwrap();
        }
        tx.commit().unwrap();
        assert_eq!(of(&db, 3).unwrap(), None);
        assert_eq!(of(&db, 4).unwrap().as_ref(), Some(&kept));
        let tx = db.transaction().unwrap();
        put(&tx, 503, None).unwrap();
        tx.commit().unwrap();
        assert_eq!(of(&db, 503).unwrap(), None);
    }
}
