//! SQL of the person's own in a conversation: typed where a question goes,
//! or an answer's query they changed in Query and sent back. It runs as a
//! turn, its rows drawn like any answer's. And answers kept from another
//! day, with their rows as they were: read again when the person says so.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui::{AsyncApp, Context, SharedString, WeakEntity};
use sequelizer_context::ask;
use sequelizer_editor::diff::{self, Change};
use sequelizer_engine::chart::Look;
use sequelizer_sql::{Dialect, Narrowed};
use sequelizer_store::{Actor, Audit, Scope, ThreadQuery, Whose};

use super::aged::Age;
use super::ask::view::card_name;
use super::ask::{Asking, Phase, Ran};
use super::{Assistant, AssistantEvent, Queued, State, Turn};
use crate::local::Local;
use crate::shell::questions::answer_of;
use crate::shell::questions::reader::MOST;

/// The person's SQL, as they sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Own {
    /// Typed, or changed from an answer's.
    pub(super) whose: Whose,
    pub(super) sql: Box<str>,
    /// What a model may be told of it: no value.
    pub(super) shape: Box<str>,
    /// Its card's name, where the query it came from gives it one.
    pub(super) name: Option<Box<str>>,
    /// It changes data: it isn't run from a conversation.
    pub(super) changes: bool,
}

impl Own {
    fn new(dialect: Dialect, whose: Whose, sql: &str, name: Option<Box<str>>) -> Self {
        let sql = sql.trim().trim_end_matches(';').trim_end();
        Self {
            whose,
            sql: sql.into(),
            shape: sequelizer_sql::without_values(dialect, sql).into(),
            name,
            changes: sequelizer_sql::changes_rows(dialect, sql)
                || sequelizer_sql::changes_structure(dialect, sql),
        }
    }

    /// The question as a model is told it: its SQL goes apart, without its
    /// values, and only where query text may be sent.
    pub(super) const fn told(&self) -> &'static str {
        match self.whose {
            Whose::Changed => "I changed the query before this one and ran it.",
            Whose::Typed | Whose::Written => "I ran a query of my own.",
        }
    }
}

/// How many lines were added and how many went, said:
/// "You added a line.", "You changed 2 lines.", "You took out a line."
pub(in crate::shell) fn changed_said((added, gone): (usize, usize)) -> Option<String> {
    let (did, lines) = match (added, gone) {
        (0, 0) => return None,
        (added, 0) => ("added", added),
        (0, gone) => ("took out", gone),
        (added, gone) => ("changed", added.max(gone)),
    };
    Some(if lines == 1 {
        format!("You {did} a line.")
    } else {
        format!("You {did} {lines} lines.")
    })
}

/// What `after` keeps that `before` didn't, when the change is one plain
/// condition added.
fn narrowed(dialect: Dialect, before: &str, after: &str) -> Option<Narrowed> {
    let changes = diff::lines(before, after);
    let mut made = changes
        .iter()
        .filter(|change| !matches!(change, Change::Same(_)));
    match (made.next(), made.next()) {
        (Some(Change::Added(line)), None) => sequelizer_sql::narrowing(dialect, line),
        _ => None,
    }
}

/// The turn's words and its card's name, for a query changed from the one
/// called `name`.
fn named(name: &str, change: Option<&Narrowed>) -> (String, String) {
    const CHANGED: &str = "You changed the query";
    match change {
        Some(Narrowed::Only(what)) => (
            format!("{CHANGED}: only {what}"),
            format!("{name}, {what} only"),
        ),
        Some(Narrowed::Without(what)) => (
            format!("{CHANGED}: without {what}"),
            format!("{name}, without {what}"),
        ),
        None => (CHANGED.to_owned(), format!("{name}, changed")),
    }
}

/// An answer that was slow, to be looked into in Optimise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slow {
    pub name: SharedString,
    pub sql: Box<str>,
    pub ms: u64,
}

impl Slow {
    pub(in crate::shell) fn ms(&self) -> f64 {
        Duration::from_millis(self.ms).as_secs_f64() * 1_000.
    }
}

impl Turn {
    /// The question as a model is told it.
    pub(super) fn asks(&self) -> &str {
        self.own.as_ref().map_or(&self.question, |own| own.told())
    }

    /// Its query as the model wrote it, those of `values` in it by their
    /// place there (`:v1`). None for one the person wrote or changed,
    /// whose values have no names a model was told.
    pub(super) fn query_named(&self, values: &[&str]) -> Option<String> {
        let asking = self.ask.as_ref()?;
        if self.own.is_some() || asking.changes().is_some() {
            return None;
        }
        let known = asking.reading.known();
        let its: Vec<&str> = known.iter().map(|known| &*known.value).collect();
        let sql = ask::fill(asking.written.as_deref()?, &its).ok()?;
        Some(ask::named(&sql, values))
    }

    /// What the person wrote, to be written another way.
    pub(super) fn words(&self) -> &str {
        self.own.as_ref().map_or(&self.question, |own| &own.sql)
    }

    /// Its query as the store keeps it.
    pub(super) fn kept_query(&self, name: String) -> Option<ThreadQuery> {
        let asking = self.ask.as_ref()?;
        Some(ThreadQuery {
            sql: asking.sql.clone()?, // the store's own copy
            name: name.into(),
            whose: self.own.as_ref().map_or(Whose::Written, |own| own.whose),
            read_at: asking.read_at,
            chart: asking.look.as_ref().map(|look| look.written().into()),
            rows: asking.kept_rows(),
        })
    }

    /// Its rows are from a while ago, or too many to have been kept:
    /// what Refresh reads.
    pub(super) fn is_aged(&self, now: SystemTime) -> bool {
        self.ask.as_ref().is_some_and(|asking| {
            asking.phase == Phase::Done
                && asking.read_at.is_some()
                && (asking.ran.is_none() || asking.age(now) != Age::Fresh)
        })
    }
}

/// A kept answer's query, its words apart from it, and the person's SQL
/// when it was theirs.
pub(super) fn from_kept(
    query: ThreadQuery,
    answer: &str,
    dialect: Dialect,
) -> (Asking, Option<Rc<Own>>) {
    let parts = sequelizer_context::parts(answer);
    let mut words = Vec::new();
    let mut written = None;
    for part in parts {
        match part {
            sequelizer_context::Part::Text(text) => words.push(text.trim()),
            sequelizer_context::Part::Sql(sql) => written = Some(sql.into()),
            sequelizer_context::Part::Go(_) => {}
        }
    }
    let own = (query.whose != Whose::Written).then(|| {
        // Its card keeps the name beside it.
        let name = Some(query.name.clone());
        Rc::new(Own::new(dialect, query.whose, &query.sql, name))
    });
    let look = query.chart.as_deref().and_then(Look::read);
    let rows = query.rows.as_ref();
    let ran = rows.map(|rows| Ran::from_kept(rows, &query.sql, dialect).drawn_as(look.as_ref()));
    let asking = Asking {
        phase: Phase::Done,
        look,
        moved_on: rows.is_some_and(|rows| rows.moved_on),
        ran,
        sql: Some(query.sql),
        written,
        name: Some(query.name),
        read_at: query.read_at,
        summary: words.join("\n\n"),
        ..Asking::new()
    };
    (asking, own)
}

impl Assistant {
    /// `text` as the person's own SQL, when it is SQL.
    pub(super) fn typed(&self, text: &str) -> Option<Rc<Own>> {
        let dialect = self.dialect();
        sequelizer_sql::is_sql(dialect, text, &self.catalog, &[dialect.home_schema()])
            .then(|| Rc::new(Own::new(dialect, Whose::Typed, text, None)))
    }

    /// Runs `after` in this conversation: the query `before`, which an
    /// answer here wrote, as the person changed it.
    pub(in crate::shell) fn send_back(
        &mut self,
        before: &str,
        after: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let dialect = self.dialect();
        let change = narrowed(dialect, before, after);
        let (question, name) = named(name, change.as_ref());
        let own = Own::new(dialect, Whose::Changed, after, Some(name.into()));
        self.ask_about(
            Queued {
                question: question.into(),
                about: None,
                own: Some(Rc::new(own)),
                aside: false,
            },
            cx,
        );
    }

    /// The answer whose query was `before` uses `after`, which returned the
    /// same rows, and is read again here: how long it takes is measured
    /// where the first was. In a conversation still being opened, once it
    /// is shown.
    pub(in crate::shell) fn use_faster(
        &mut self,
        before: Box<str>,
        after: Box<str>,
        cx: &mut Context<Self>,
    ) {
        if self.opening.is_some() {
            self.faster = Some((before, after));
            return;
        }
        let dialect = self.dialect();
        let found = self.turns.iter_mut().rev().find_map(|turn| {
            let asking = turn.ask.as_mut()?;
            (asking.sql.as_deref() == Some(&*before)).then_some((turn.id, asking))
        });
        let Some((id, asking)) = found else {
            return;
        };
        if asking.written.is_some() {
            asking.written = Some(sequelizer_sql::without_values(dialect, &after).into());
        }
        asking.sql = Some(after);
        // The first figure stays, however often it is made faster.
        let took = asking.ran.as_ref().map(|ran| ran.ms);
        asking.was_ms = asking.was_ms.or(took);
        // Detached on purpose: it holds the assistant weakly and ends with
        // its one read.
        cx.spawn(async move |this, cx| {
            again(&this, id, cx).await;
            this.update(cx, |assistant, cx| {
                let at = assistant.turns.iter().position(|turn| turn.id == id);
                if let Some(at) = at {
                    assistant.keep_again(at, cx);
                }
            })
            // The window closed meanwhile.
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The first answer, as pressing how long it took sends it.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn first_slow(&self) -> Option<Slow> {
        slow(&self.turns, 0)
    }

    /// How many answers here are from a while ago.
    pub(super) fn aged(&self) -> usize {
        let now = SystemTime::now();
        self.turns.iter().filter(|turn| turn.is_aged(now)).count()
    }

    /// Every answer here whose rows were kept has them from now.
    pub(super) fn was_read_again(&self) -> bool {
        self.aged() == 0
            && self
                .turns
                .iter()
                .any(|turn| turn.earlier && turn.ask.is_some())
    }

    pub(super) fn is_reading_again(&self) -> bool {
        self.reading_again.is_some()
    }

    /// Reads the rows of kept answers again, one after another: the turn
    /// with id `only`, or every one. As the person, in the window's own
    /// read-only session; nothing goes to a model.
    pub(super) fn read_again(&mut self, only: Option<u64>, cx: &mut Context<Self>) {
        if self.reading_again.is_some() {
            return;
        }
        let now = SystemTime::now();
        let turns: Vec<u64> = self
            .turns
            .iter()
            .filter(|turn| only.map_or_else(|| turn.is_aged(now), |id| id == turn.id))
            .map(|turn| turn.id)
            .collect();
        self.reading_again = Some(cx.spawn(async move |this, cx| {
            for turn in turns {
                again(&this, turn, cx).await;
                this.update(cx, |assistant, cx| {
                    let at = assistant.turns.iter().position(|one| one.id == turn);
                    if let Some(at) = at {
                        assistant.keep_again(at, cx);
                    }
                })
                // The window closed meanwhile.
                .ok();
            }
            this.update(cx, |assistant, cx| {
                assistant.reading_again = None;
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }
}

/// An answer that took as long as it did, for Optimise.
pub(super) fn slow(turns: &[Turn], index: usize) -> Option<Slow> {
    let asking = turns.get(index)?.ask.as_ref()?;
    Some(Slow {
        name: card_name(turns, index).into(),
        sql: asking.sql.clone()?, // Optimise's own
        ms: asking.ran.as_ref()?.ms,
    })
}

/// Reads the rows of the turn with id `id` again.
pub(super) async fn again(this: &WeakEntity<Assistant>, id: u64, cx: &mut AsyncApp) {
    let ready = this
        .update(cx, |assistant, cx| {
            let place = assistant.place.as_ref()?;
            let scope = (place.label.clone(), place.database.clone()); // the store's own
            let reader = assistant.own.clone()?;
            let turn = assistant.turns.iter_mut().find(|turn| turn.id == id)?;
            let question: Box<str> = turn.asks().into();
            let asking = turn.ask.as_mut()?;
            if asking.phase != Phase::Done {
                return None; // still being answered, or read already
            }
            asking.phase = Phase::Again;
            asking.why = None;
            asking.tried = None;
            cx.notify();
            Some((scope, reader, question, asking.sql.clone()?)) // outlives this look
        })
        .ok()
        .flatten();
    let Some(((label, database), reader, question, sql)) = ready else {
        return;
    };
    let read = answer_of(&reader, &sql, None, MOST, cx).await;
    let outcome = match &read {
        Ok(read) => format!("ok, {} rows, read again", read.listed.rows.len()),
        Err(why) => format!("failed: {why}"),
    };
    cx.update(|cx| {
        cx.global::<Local>().send(move |store| {
            let audit = Audit {
                scope: Scope {
                    connection: &label,
                    database: &database,
                },
                actor: Actor::Person,
                surface: sequelizer_engine::Surface::Converse,
                sql: &sql,
                question: Some(&question),
                approved_by: None,
                outcome: &outcome,
            };
            // The rows were read either way; the log is Sequelizer's own.
            let done = store.audit(&audit);
            store.noted(done);
        });
    });
    this.update(cx, |assistant, cx| {
        let turn = assistant.turns.iter_mut().find(|turn| turn.id == id);
        let Some(asking) = turn.and_then(|turn| turn.ask.as_mut()) else {
            return;
        };
        asking.phase = Phase::Done;
        match read {
            Ok(read) => {
                let ms = u64::try_from(read.took.as_millis()).unwrap_or(u64::MAX);
                let was = asking.ran.take();
                let alike = was
                    .as_ref()
                    .is_none_or(|was| was.listed.columns == read.listed.columns);
                // Other columns are another answer, drawn as suits them.
                asking.look = asking.look.take().filter(|_| alike);
                let same = was
                    .as_ref()
                    .is_none_or(|was| was.listed.rows == read.listed.rows);
                asking.moved_on |= !same && !asking.summary.is_empty();
                asking.read_at = Some(SystemTime::now());
                let ran = Ran {
                    more: read.more,
                    // The period before is over: its figures stand.
                    before: was.and_then(|was| was.before).filter(|_| alike),
                    ..Ran::of(read.listed, ms)
                };
                asking.ran = Some(ran.drawn_as(asking.look.as_ref()));
            }
            Err(why) => asking.why = Some(format!("It didn't run: {why}").into()),
        }
        cx.notify();
    })
    // The window closed meanwhile.
    .ok();
}

/// An answer's query and its name, for the tab it opens in.
pub(super) fn opened(turns: &[Turn], index: usize) -> Option<AssistantEvent> {
    let asking = turns.get(index)?.ask.as_ref()?;
    let tried = asking.tried.as_ref().map(|tried| &*tried.sql);
    let sql = asking.sql.as_deref().or(tried)?;
    Some(AssistantEvent::OpenAnswer {
        name: SharedString::from(card_name(turns, index)),
        // The query tab keeps its own copy.
        sql: sql.into(),
        took: asking.ran.as_ref().map(|ran| Duration::from_millis(ran.ms)),
    })
}

/// What stopped the person's SQL before it ran.
pub(super) const CHANGES: &str =
    "This changes data, so it isn't run from here. Open it in Query to run it yourself.";

/// Before the tables are read there is nothing to run it against.
pub(super) fn too_soon() -> State {
    State::Stopped("The tables here couldn't be read, so this wasn't run.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PG: Dialect = Dialect::Postgres;
    const WEEKS: &str = "SELECT week, count(*)\nFROM refunds\nWHERE at > '2026-10-05'\nGROUP BY 1";

    #[test]
    fn a_changed_query_says_what_it_keeps_or_only_that_it_changed() {
        let damaged = WEEKS.replace("\nGROUP", "\n  AND reason = 'damaged'\nGROUP");
        let change = narrowed(PG, WEEKS, &damaged);
        assert_eq!(
            named("Refunds per week", change.as_ref()),
            (
                "You changed the query: only damaged".to_owned(),
                "Refunds per week, damaged only".to_owned()
            )
        );
        assert_eq!(changed_said((1, 0)).unwrap(), "You added a line.");
        let other = WEEKS.replace("2026-10-05", "2026-11-01");
        assert_eq!(narrowed(PG, WEEKS, &other), None);
        assert_eq!(changed_said((1, 1)).unwrap(), "You changed a line.");
        assert_eq!(changed_said((0, 2)).unwrap(), "You took out 2 lines.");
        assert_eq!(changed_said((0, 0)), None);
    }

    #[test]
    fn what_a_model_is_told_of_it_holds_no_value() {
        let own = Own::new(
            PG,
            Whose::Typed,
            "SELECT 1 FROM t WHERE c = 'secret';\n",
            None,
        );
        assert_eq!(&*own.sql, "SELECT 1 FROM t WHERE c = 'secret'");
        assert!(!own.shape.contains("secret") && !own.told().contains("secret"));
        assert!(!own.changes);
        assert!(Own::new(PG, Whose::Typed, "DELETE FROM t WHERE c = 1", None).changes);
    }

    #[test]
    fn a_kept_answer_comes_back_with_its_words_apart_from_its_query() {
        let query = ThreadQuery {
            sql: "SELECT 1 WHERE c = 'DE'".into(),
            name: "Sales".into(),
            whose: Whose::Changed,
            read_at: Some(SystemTime::UNIX_EPOCH),
            chart: None,
            rows: None,
        };
        let (asking, own) = from_kept(query, "€41,380.\n\n```sql\nSELECT 1 WHERE c = :v1\n```", PG);
        assert_eq!(asking.summary, "€41,380.");
        assert_eq!(asking.written.as_deref(), Some("SELECT 1 WHERE c = :v1"));
        assert_eq!(asking.sql.as_deref(), Some("SELECT 1 WHERE c = 'DE'"));
        assert_eq!(own.unwrap().whose, Whose::Changed);
    }
}
