//! Questions: queries worth keeping, with their filters, how each is
//! drawn, and every version of what it asks. Kept for a database, so all
//! its environments have the same ones. Never an answer's rows.

use std::time::SystemTime;

use rusqlite::{Row, Transaction, params};
use sequelizer_engine::chart::pivot::Turn;
use sequelizer_engine::chart::{Chart, Look};
use sequelizer_engine::question::{Accepts, Asks, Blank, CameFrom, built_from, built_text};

use crate::{Error, Result, Scope, Store, time};

/// A question as its list shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub id: i64,
    pub name: Box<str>,
    /// What it answers, in the person's words.
    pub answers: Box<str>,
    /// Empty for none.
    pub folder: Box<str>,
    pub starred: bool,
    pub came: CameFrom,
    pub look: Look,
    /// What each filter people may change is called.
    pub filters: Vec<Box<str>>,
    pub created_at: SystemTime,
    pub ran_at: Option<SystemTime>,
}

/// A question to keep.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewQuestion {
    pub name: Box<str>,
    pub answers: Box<str>,
    pub folder: Box<str>,
    pub came: CameFrom,
    pub look: Look,
    pub asks: Asks,
}

/// What a question asked from some moment on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub number: u32,
    pub at: SystemTime,
    /// What changed, in a line.
    pub said: Box<str>,
    pub asks: Asks,
}

const COLUMNS: &str = "id, name, answers, folder, starred, came, thread, chart, stands_above, \
                       line_at, line_word, before, turn, created_at, ran_at";

impl Store {
    /// A database's questions, by name.
    pub fn questions(&self, scope: Scope<'_>) -> Result<Vec<Question>> {
        let mut found = self
            .db
            .prepare(&format!(
                "SELECT {COLUMNS} FROM question WHERE connection = ?1 AND database = ?2
                 ORDER BY name COLLATE NOCASE, id"
            ))?
            .query_map(params![scope.connection, scope.database], question)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut blanks = self.db.prepare(
            "SELECT b.question, b.called FROM question_blank b
             JOIN question q ON q.id = b.question
             WHERE q.connection = ?1 AND q.database = ?2 AND b.changes
               AND b.version = (SELECT max(number) FROM question_version v
                                WHERE v.question = b.question)
             ORDER BY b.question, b.position",
        )?;
        let mut rows = blanks.query(params![scope.connection, scope.database])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            if let Some(question) = found.iter_mut().find(|q| q.id == id) {
                question.filters.push(row.get(1)?);
            }
        }
        Ok(found)
    }

    /// What question `id` asks now; `None` once it is deleted.
    pub fn question_asks(&self, id: i64) -> Result<Option<Asks>> {
        Ok(self
            .versions_of(id, Some(1))?
            .into_iter()
            .next()
            .map(|version| version.asks))
    }

    /// Every version of question `id`, the newest first.
    pub fn question_versions(&self, id: i64) -> Result<Vec<Version>> {
        self.versions_of(id, None)
    }

    fn versions_of(&self, id: i64, most: Option<u32>) -> Result<Vec<Version>> {
        let mut versions = self
            .db
            .prepare(
                "SELECT number, at, said, sql, built FROM question_version
                 WHERE question = ?1 ORDER BY number DESC LIMIT ?2",
            )?
            // A negative LIMIT is none.
            .query_map(params![id, most.map_or(-1, i64::from)], |row| {
                Ok(Version {
                    number: row.get(0)?,
                    at: time(row.get(1)?),
                    said: row.get(2)?,
                    asks: Asks {
                        sql: row.get(3)?,
                        blanks: Vec::new(),
                        // One this build can't read is still its SQL.
                        built: row
                            .get::<_, Option<String>>(4)?
                            .and_then(|text| built_from(&text)),
                    },
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut blanks = self.db.prepare(
            "SELECT name, called, accepts, source, many, starts, may_be_empty, changes
             FROM question_blank WHERE question = ?1 AND version = ?2 ORDER BY position",
        )?;
        for version in &mut versions {
            version.asks.blanks = blanks
                .query_map(params![id, version.number], blank)?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(versions)
    }

    /// Keeps a question. Returns its id.
    pub fn save_question(&mut self, scope: Scope<'_>, new: &NewQuestion) -> Result<i64> {
        let name = named(&new.name)?;
        let tx = self.db.transaction()?;
        let thread = match new.came {
            CameFrom::Conversation(thread) => thread,
            CameFrom::Questions | CameFrom::Query | CameFrom::Explorer => None,
        };
        tx.execute(
            // A conversation deleted meanwhile is only not led back to.
            "INSERT INTO question (connection, database, name, answers, folder, came, chart, thread)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, (SELECT id FROM thread WHERE id = ?8))",
            params![
                scope.connection,
                scope.database,
                name,
                new.answers.trim(),
                new.folder.trim(),
                new.came.key(),
                new.look.chart.key(),
                thread,
            ],
        )?;
        let id = tx.last_insert_rowid();
        write_look(&tx, id, &new.look)?;
        write_version(&tx, id, 1, "First version", &new.asks)?;
        tx.commit()?;
        Ok(id)
    }

    /// Makes `asks` what question `id` asks, as a new version; nothing
    /// where it asks that already. Returns whether it changed.
    pub fn change_question(&mut self, id: i64, asks: &Asks) -> Result<bool> {
        let Some(now) = self.question_asks(id)? else {
            return Ok(false);
        };
        let Some(said) = asks.changed_from(&now) else {
            return Ok(false);
        };
        self.add_version(id, &said, asks)?;
        Ok(true)
    }

    /// Makes version `number` of question `id` the one in force again, as
    /// a new version. Returns whether there was one.
    pub fn bring_back_question(&mut self, id: i64, number: u32) -> Result<bool> {
        let versions = self.versions_of(id, None)?;
        let Some(version) = versions.into_iter().find(|v| v.number == number) else {
            return Ok(false);
        };
        self.add_version(id, &format!("Version {number} again"), &version.asks)?;
        Ok(true)
    }

    /// Has question `id` ask `sql` in place of `was`, its filters as they
    /// are; `said` is the line its versions show. Returns whether it did:
    /// one changed meanwhile is left as it is.
    pub fn rewrite_question(&mut self, id: i64, was: &str, sql: &str, said: &str) -> Result<bool> {
        let Some(now) = self.question_asks(id)?.filter(|now| &*now.sql == was) else {
            return Ok(false);
        };
        let asks = Asks {
            sql: sql.into(),
            // What was picked no longer writes this SQL.
            built: None,
            ..now
        };
        self.add_version(id, said, &asks)?;
        Ok(true)
    }

    fn add_version(&mut self, id: i64, said: &str, asks: &Asks) -> Result<()> {
        let tx = self.db.transaction()?;
        let number = tx.query_row(
            "SELECT coalesce(max(number), 0) + 1 FROM question_version WHERE question = ?1",
            [id],
            |row| row.get(0),
        )?;
        write_version(&tx, id, number, said, asks)?;
        tx.commit()?;
        Ok(())
    }

    /// Renames question `id`, says what it answers, or moves it.
    pub fn tell_question(&self, id: i64, name: &str, answers: &str, folder: &str) -> Result<()> {
        self.db.execute(
            "UPDATE question SET name = ?2, answers = ?3, folder = ?4 WHERE id = ?1",
            params![id, named(name)?, answers.trim(), folder.trim()],
        )?;
        Ok(())
    }

    pub fn star_question(&self, id: i64, starred: bool) -> Result<()> {
        self.db.execute(
            "UPDATE question SET starred = ?2 WHERE id = ?1",
            params![id, starred],
        )?;
        Ok(())
    }

    /// Keeps how question `id` is drawn.
    pub fn look_question(&mut self, id: i64, look: &Look) -> Result<()> {
        let tx = self.db.transaction()?;
        write_look(&tx, id, look)?;
        tx.commit()?;
        Ok(())
    }

    /// Notes that question `id` was answered just now.
    pub fn note_question_ran(&self, id: i64) -> Result<()> {
        self.db.execute(
            "UPDATE question SET ran_at = unixepoch() WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    /// Deletes question `id` and its versions. Returns whether it was there.
    pub fn forget_question(&self, id: i64) -> Result<bool> {
        let gone = self
            .db
            .execute("DELETE FROM question WHERE id = ?1", [id])?;
        Ok(gone > 0)
    }

    /// Renames a folder: every question in it moves; one of that name
    /// already is joined.
    pub fn rename_question_folder(&self, scope: Scope<'_>, from: &str, to: &str) -> Result<()> {
        self.db.execute(
            "UPDATE question SET folder = ?4
             WHERE connection = ?1 AND database = ?2 AND folder = ?3",
            params![scope.connection, scope.database, from, to.trim()],
        )?;
        Ok(())
    }
}

fn named(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::Unreadable("a question without a name".into()));
    }
    Ok(name)
}

fn question(row: &Row<'_>) -> rusqlite::Result<Question> {
    let line_at: Option<f64> = row.get("line_at")?;
    let word: Box<str> = row.get("line_word")?;
    Ok(Question {
        id: row.get("id")?,
        name: row.get("name")?,
        answers: row.get("answers")?,
        folder: row.get("folder")?,
        starred: row.get("starred")?,
        came: CameFrom::of_key(&row.get::<_, String>("came")?, row.get("thread")?),
        look: Look {
            // A chart a newer build added is a table here.
            chart: Chart::of_key(&row.get::<_, String>("chart")?).unwrap_or_default(),
            stands_above: row.get("stands_above")?,
            line: line_at.map(|at| (at, word)),
            before: row.get("before")?,
            turn: Turn::of_text(&row.get::<_, String>("turn")?),
        },
        filters: Vec::new(),
        created_at: time(row.get("created_at")?),
        ran_at: row.get::<_, Option<i64>>("ran_at")?.map(time),
    })
}

fn blank(row: &Row<'_>) -> rusqlite::Result<Blank> {
    Ok(Blank {
        name: row.get("name")?,
        called: row.get("called")?,
        accepts: Accepts::of_key(&row.get::<_, String>("accepts")?).unwrap_or_default(),
        from: row.get("source")?,
        many: row.get("many")?,
        starts: row.get("starts")?,
        may_be_empty: row.get("may_be_empty")?,
        changes: row.get("changes")?,
    })
}

fn write_look(tx: &Transaction<'_>, id: i64, look: &Look) -> Result<()> {
    let (line_at, word) = look
        .line
        .as_ref()
        .map_or((None, ""), |(at, word)| (Some(*at), &**word));
    tx.execute(
        "UPDATE question SET chart = ?2, stands_above = ?3, line_at = ?4, line_word = ?5,
                before = ?6, turn = ?7 WHERE id = ?1",
        params![
            id,
            look.chart.key(),
            look.stands_above,
            line_at,
            word,
            look.before,
            look.turn.as_text(),
        ],
    )?;
    Ok(())
}

fn write_version(
    tx: &Transaction<'_>,
    id: i64,
    number: u32,
    said: &str,
    asks: &Asks,
) -> Result<()> {
    tx.execute(
        "INSERT INTO question_version (question, number, said, sql, built)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            number,
            said,
            asks.sql,
            asks.built.as_ref().map(built_text)
        ],
    )?;
    let mut add = tx.prepare(
        "INSERT INTO question_blank (question, version, position, name, called, accepts, source,
                                     many, starts, may_be_empty, changes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?;
    for (position, blank) in (0_i64..).zip(&asks.blanks) {
        add.execute(params![
            id,
            number,
            position,
            blank.name,
            blank.called,
            blank.accepts.key(),
            blank.from,
            blank.many,
            blank.starts,
            blank.may_be_empty,
            blank.changes,
        ])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::question::Built;

    use super::*;

    const SHOP: Scope<'_> = Scope {
        connection: "database:1",
        database: "",
    };

    fn refunds() -> NewQuestion {
        NewQuestion {
            name: "Refunds by week".into(),
            answers: "How many refunds, week by week".into(),
            folder: "Returns".into(),
            asks: Asks {
                sql: "SELECT 1 FROM refunds WHERE at >= :since AND reason = :reason".into(),
                blanks: vec![
                    Blank {
                        accepts: Accepts::Date,
                        starts: "30 days ago".into(),
                        ..Blank::named("since")
                    },
                    Blank {
                        accepts: Accepts::List,
                        from: Some("sales.refunds.reason".into()),
                        many: true,
                        may_be_empty: true,
                        ..Blank::named("reason")
                    },
                ],
                built: Some(Built::from("sales", "refunds")),
            },
            look: Look {
                line: Some((60., "usual".into())),
                turn: Turn::of_text("shaded\nacross reason"),
                ..Look::of(Chart::Columns)
            },
            ..NewQuestion::default()
        }
    }

    #[test]
    fn a_question_reads_back_as_it_was_kept() {
        let mut store = Store::open_in_memory().unwrap();
        let new = refunds();
        let id = store.save_question(SHOP, &new).unwrap();
        let kept = store.questions(SHOP).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, id);
        assert_eq!(kept[0].look, new.look);
        assert_eq!(kept[0].filters, ["Since".into(), "Reason".into()]);
        assert_eq!(kept[0].ran_at, None);
        assert_eq!(store.question_asks(id).unwrap(), Some(new.asks));
        let elsewhere = Scope {
            connection: "database:2",
            database: "",
        };
        assert_eq!(store.questions(elsewhere).unwrap(), []);
    }

    #[test]
    fn a_question_is_written_another_way_unless_it_changed_meanwhile() {
        let mut store = Store::open_in_memory().unwrap();
        let new = refunds();
        let id = store.save_question(SHOP, &new).unwrap();
        assert!(
            !store
                .rewrite_question(id, "SELECT 0", "SELECT 2", "")
                .unwrap()
        );
        assert!(
            !store
                .rewrite_question(id + 1, &new.asks.sql, "SELECT 2", "")
                .unwrap()
        );
        let was = &new.asks.sql;
        assert!(
            store
                .rewrite_question(id, was, "SELECT 2", "2 s became 1 s")
                .unwrap()
        );
        let versions = store.question_versions(id).unwrap();
        assert_eq!((versions.len(), &*versions[0].said), (2, "2 s became 1 s"));
        assert_eq!(&*versions[0].asks.sql, "SELECT 2");
        assert_eq!(versions[0].asks.blanks, new.asks.blanks);
        assert_eq!(versions[0].asks.built, None);
    }

    #[test]
    fn each_change_is_a_version_and_an_old_one_comes_back_as_a_new_one() {
        let mut store = Store::open_in_memory().unwrap();
        let new = refunds();
        let id = store.save_question(SHOP, &new).unwrap();
        assert!(!store.change_question(id, &new.asks).unwrap());
        let other = Asks {
            sql: "SELECT 2".into(),
            ..Asks::default()
        };
        assert!(store.change_question(id, &other).unwrap());
        assert!(store.bring_back_question(id, 1).unwrap());
        assert!(!store.bring_back_question(id, 9).unwrap());
        let versions = store.question_versions(id).unwrap();
        let said: Vec<(u32, &str)> = versions.iter().map(|v| (v.number, &*v.said)).collect();
        assert_eq!(
            said,
            [
                (3, "Version 1 again"),
                (2, "No longer asks for Since, Reason"),
                (1, "First version")
            ]
        );
        assert_eq!(versions[0].asks, new.asks);
        assert_eq!(versions[1].asks, other);
        assert_eq!(store.questions(SHOP).unwrap()[0].filters.len(), 2);
    }

    #[test]
    fn it_is_renamed_moved_starred_drawn_otherwise_and_deleted() {
        let mut store = Store::open_in_memory().unwrap();
        let id = store.save_question(SHOP, &refunds()).unwrap();
        store.tell_question(id, " Refunds ", "", "Money").unwrap();
        store.star_question(id, true).unwrap();
        store.look_question(id, &Look::of(Chart::Line)).unwrap();
        store.note_question_ran(id).unwrap();
        store
            .rename_question_folder(SHOP, "Money", "Finance")
            .unwrap();
        let kept = store.questions(SHOP).unwrap();
        assert_eq!(&*kept[0].name, "Refunds");
        assert_eq!(&*kept[0].folder, "Finance");
        assert!(kept[0].starred && kept[0].ran_at.is_some());
        assert_eq!(kept[0].look, Look::of(Chart::Line));
        assert!(store.tell_question(id, "  ", "", "").is_err());
        assert!(store.forget_question(id).unwrap());
        assert!(!store.forget_question(id).unwrap());
        assert_eq!(store.question_asks(id).unwrap(), None);
    }

    #[test]
    fn a_question_outlives_the_conversation_it_came_from() {
        let mut store = Store::open_in_memory().unwrap();
        let new = NewQuestion {
            came: CameFrom::Conversation(Some(41)),
            ..refunds()
        };
        store.save_question(SHOP, &new).unwrap();
        assert_eq!(
            store.questions(SHOP).unwrap()[0].came,
            CameFrom::Conversation(None)
        );
    }
}
