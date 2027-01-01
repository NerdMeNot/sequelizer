//! What is kept for a database, with the SQL each has: what a table is used
//! by, and what a person opened lately. The SQL stays on this Mac.

use std::collections::BTreeMap;
use std::time::SystemTime;

use rusqlite::params;

use crate::{Result, Scope, Store, time};

/// Something kept that reads the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeptAs {
    Question(i64),
    Dashboard(i64),
    /// A conversation: its thread.
    Thread(i64),
}

/// It, with its statements as they are now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub what: KeptAs,
    pub name: Box<str>,
    /// When a person last opened it; never said of a conversation.
    pub opened_at: Option<SystemTime>,
    /// A dashboard's are its questions'; a conversation's, those its
    /// answers ran and read.
    pub sql: Vec<Box<str>>,
}

/// Conversations looked through: the newest.
const THREADS: u32 = 200;

impl Store {
    /// Whether anything a person made is kept for saved connection `id`:
    /// a question or a dashboard of `team`'s database; saved SQL, a query
    /// left open or (where `conversations` can be read) a conversation of
    /// its own, kept under `here`. It can be reached without connecting.
    pub fn has_work(
        &self,
        id: i64,
        team: Scope<'_>,
        here: Scope<'_>,
        conversations: bool,
    ) -> Result<bool> {
        let found = self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM question WHERE connection = ?1 AND database = ?2)
                 OR EXISTS (SELECT 1 FROM dashboard WHERE connection = ?1 AND database = ?2)
                 OR EXISTS (SELECT 1 FROM saved_sql WHERE connection = ?3 AND database = ?4)
                 OR (?5 AND EXISTS (SELECT 1 FROM thread
                                    WHERE connection = ?3 AND database = ?4))
                 OR EXISTS (SELECT 1 FROM open_tab
                            WHERE connection = ?6 AND kind = 'query' AND trim(sql) <> '')",
            params![
                team.connection,
                team.database,
                here.connection,
                here.database,
                conversations,
                id
            ],
            |row| row.get(0),
        )?;
        Ok(found)
    }

    /// The questions and dashboards of `team`'s database, by name, then the
    /// newest conversations of the connection `here`.
    pub fn kept(&self, team: Scope<'_>, here: Scope<'_>) -> Result<Vec<Kept>> {
        const QUESTIONS: &str = "SELECT q.id, q.name, q.opened_at, v.sql
             FROM question q JOIN question_version v ON v.question = q.id
             WHERE q.connection = ?1 AND q.database = ?2
               AND v.number = (SELECT max(number) FROM question_version
                               WHERE question = q.id)
             ORDER BY q.name COLLATE NOCASE, q.id";
        const DASHBOARDS: &str = "SELECT d.id, d.name, d.opened_at, v.sql
             FROM dashboard d
             LEFT JOIN dashboard_tile t ON t.dashboard = d.id
             LEFT JOIN question_version v ON v.question = t.question
               AND v.number = (SELECT max(number) FROM question_version
                               WHERE question = t.question)
             WHERE d.connection = ?1 AND d.database = ?2
             ORDER BY d.name COLLATE NOCASE, d.id, t.tile";
        const CONVERSATIONS: &str = "WITH newest AS (
                 SELECT id, title FROM thread
                 WHERE connection = ?1 AND database = ?2 ORDER BY id DESC LIMIT ?3)
             SELECT n.id, n.title, NULL, u.sql FROM newest n
             JOIN thread_turn u ON u.thread = n.id WHERE u.sql IS NOT NULL
             UNION
             SELECT n.id, n.title, NULL, s.text FROM newest n
             JOIN thread_turn u ON u.thread = n.id
             JOIN thread_step s ON s.turn = u.id
             WHERE s.kind IN ('read', 'timed') AND s.ok
             ORDER BY 1 DESC";
        let of = |sql: &str, scope: Scope<'_>, what: fn(i64) -> KeptAs| -> Result<Vec<Kept>> {
            let mut statement = self.db.prepare(sql)?;
            let mut rows = if statement.parameter_count() == 3 {
                statement.query(params![scope.connection, scope.database, THREADS])?
            } else {
                statement.query(params![scope.connection, scope.database])?
            };
            let mut found: Vec<Kept> = Vec::new();
            let mut places: BTreeMap<i64, usize> = BTreeMap::new();
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let at = *places.entry(id).or_insert(found.len());
                if at == found.len() {
                    found.push(Kept {
                        what: what(id),
                        name: row.get(1)?,
                        opened_at: row.get::<_, Option<i64>>(2)?.map(time),
                        sql: Vec::new(),
                    });
                }
                if let (Some(kept), Some(sql)) = (found.get_mut(at), row.get(3)?) {
                    kept.sql.push(sql);
                }
            }
            Ok(found)
        };
        let mut kept = of(QUESTIONS, team, KeptAs::Question)?;
        kept.extend(of(DASHBOARDS, team, KeptAs::Dashboard)?);
        kept.extend(of(CONVERSATIONS, here, KeptAs::Thread)?);
        Ok(kept)
    }

    /// Notes that a person opened a question or a dashboard just now.
    pub fn note_opened(&self, what: KeptAs) -> Result<()> {
        let (sql, id) = match what {
            KeptAs::Question(id) => (
                "UPDATE question SET opened_at = unixepoch() WHERE id = ?1",
                id,
            ),
            KeptAs::Dashboard(id) => (
                "UPDATE dashboard SET opened_at = unixepoch() WHERE id = ?1",
                id,
            ),
            // Converse lists them by day already.
            KeptAs::Thread(_) => return Ok(()),
        };
        self.db.execute(sql, [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::dashboard::grid::Spot;
    use sequelizer_engine::dashboard::{Board, Shown, Shows, Tile};
    use sequelizer_engine::question::Asks;

    use super::*;
    use crate::{NewQuestion, StepKind, ThreadQuery, ThreadStep, ThreadTurn, Whose};

    const TEAM: Scope<'_> = Scope {
        connection: "database:1",
        database: "",
    };
    const HERE: Scope<'_> = Scope {
        connection: "staging",
        database: "shop",
    };

    fn asks(sql: &str) -> Asks {
        Asks {
            sql: sql.into(),
            ..Asks::default()
        }
    }

    #[test]
    fn what_is_kept_comes_with_its_sql_as_it_is_now() {
        let mut store = Store::open_in_memory().unwrap();
        let new = NewQuestion {
            name: "Refunds".into(),
            asks: asks("SELECT 1"),
            ..NewQuestion::default()
        };
        let question = store.save_question(TEAM, &new).unwrap();
        store.change_question(question, &asks("SELECT 2")).unwrap();
        let tile = |id, down, shows| Tile {
            id,
            tab: 0,
            spot: Spot::new(0, down, 4, 4),
            shows,
        };
        let board = Board {
            name: "Returns".into(),
            tabs: Vec::new(),
            tiles: vec![
                tile(1, 0, Shows::Question(Box::new(Shown::of(question)))),
                tile(2, 4, Shows::Text("Read on Mondays".into())),
            ],
            filters: Vec::new(),
        };
        let dashboard = store.add_dashboard(TEAM, &board).unwrap();
        let thread = store
            .start_thread(HERE, "Why so many?", SystemTime::now())
            .unwrap();
        let step = |ok, text: &str| ThreadStep {
            kind: StepKind::Read,
            name: "run".into(),
            text: text.into(),
            said: Box::default(),
            ok,
        };
        let turn = ThreadTurn {
            question: "Why so many?".into(),
            steps: vec![step(true, "SELECT 4"), step(false, "SELECT 5")],
            answer: Box::default(),
            model: Box::default(),
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            query: Some(ThreadQuery {
                sql: "SELECT 3".into(),
                name: Box::default(),
                whose: Whose::Written,
                read_at: None,
                chart: None,
                rows: None,
            }),
            about: None,
            aside: false,
        };
        store.add_thread_turn(thread, &turn).unwrap();

        let kept = store.kept(TEAM, HERE).unwrap();
        let said: Vec<(KeptAs, Vec<&str>)> = kept
            .iter()
            .map(|kept| (kept.what, kept.sql.iter().map(|sql| &**sql).collect()))
            .collect();
        assert_eq!(
            said,
            [
                (KeptAs::Question(question), vec!["SELECT 2"]),
                (KeptAs::Dashboard(dashboard), vec!["SELECT 2"]),
                (KeptAs::Thread(thread), vec!["SELECT 3", "SELECT 4"]),
            ],
            "not an older version, nor a read that failed"
        );
        assert_eq!(store.kept(HERE, TEAM).unwrap(), []);
    }

    #[test]
    fn work_kept_for_a_database_is_known_of_without_connecting() {
        let store = Store::open_in_memory().unwrap();
        let has = |store: &Store, talks| store.has_work(1, TEAM, HERE, talks).unwrap();
        assert!(!has(&store, true));

        // A conversation counts only where it can be read.
        store
            .start_thread(HERE, "Refunds?", SystemTime::now())
            .unwrap();
        assert!(has(&store, true));
        assert!(!has(&store, false));

        store.save_sql(HERE, "Refunds", "SELECT 1").unwrap();
        assert!(has(&store, false));
        assert!(!store.has_work(1, TEAM, TEAM, false).unwrap(), "not its");

        let mut store = Store::open_in_memory().unwrap();
        let new = NewQuestion {
            name: "Refunds".into(),
            asks: asks("SELECT 1"),
            ..NewQuestion::default()
        };
        store.save_question(TEAM, &new).unwrap();
        assert!(has(&store, false));
    }

    #[test]
    fn only_what_a_person_opened_has_a_time() {
        let mut store = Store::open_in_memory().unwrap();
        let new = NewQuestion {
            name: "Refunds".into(),
            asks: asks("SELECT 1"),
            ..NewQuestion::default()
        };
        let id = store.save_question(TEAM, &new).unwrap();
        // A dashboard reading it doesn't count.
        store.note_question_ran(id).unwrap();
        assert_eq!(store.kept(TEAM, HERE).unwrap()[0].opened_at, None);
        store.note_opened(KeptAs::Question(id)).unwrap();
        assert!(store.kept(TEAM, HERE).unwrap()[0].opened_at.is_some());
    }
}
