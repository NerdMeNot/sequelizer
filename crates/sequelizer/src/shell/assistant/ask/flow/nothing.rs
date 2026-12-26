//! Why an answer found nothing, looked for in the data through the AI's
//! read-only session, each read audited: whether any row has a value the
//! question names, and whether any falls in its time. Where the AI may
//! not read here, or a read is refused, nothing is said. What is found is
//! shown to the person; a follow-up is told of it in their own words.

use gpui::{AsyncApp, WeakEntity};
use sequelizer_context::ask::nothing::{BESIDE, Why, bare, outside};
use sequelizer_context::ask::shape::Shape;
use sequelizer_context::ask::{self, Day, Period, Source};
use sequelizer_context::{Name, Table};
use sequelizer_engine::filter::Family;
use sequelizer_pg::values::{held_probe, span_probe, spelled_probe, value_probe};

use super::{read_for, told};
use crate::shell::assistant::Assistant;
use crate::shell::assistant::ask::{Nothing, Phase, Ran, Session, today};

/// Whether a value is in a column.
pub(super) enum Look {
    /// As the column writes it.
    There(Box<str>),
    Nowhere,
    Unread,
}

fn at<'n>((table, column): (&'n Name, &'n str)) -> (&'n str, &'n str, &'n str) {
    (&table.schema, &table.table, column)
}

/// Looks for `value` in a column: as it is, then in any case, and as the
/// person's own words. Nothing of it goes to a model.
pub(super) async fn look(
    this: &WeakEntity<Assistant>,
    session: &Session,
    place: (&Name, &str),
    (value, words): (&str, &str),
    cx: &mut AsyncApp,
) -> Look {
    let why = "to check a value is there";
    let probe = value_probe(at(place), value, session.dialect);
    match read_for(this, session, (&probe, 1, why), cx).await {
        Ok(rows) if !rows.rows.is_empty() => return Look::There(value.into()),
        Ok(_) => {}
        Err(_) => return Look::Unread,
    }
    let probe = spelled_probe(at(place), &[value, bare(words)], session.dialect);
    match read_for(this, session, (&probe, 1, why), cx).await {
        Ok(rows) => match first(&rows) {
            Some(spelled) => Look::There(spelled.into()),
            // Withheld is not the same as none.
            None if rows.rows.is_empty() && rows.withheld.is_empty() => Look::Nowhere,
            None => Look::Unread,
        },
        Err(_) => Look::Unread,
    }
}

fn first(rows: &sequelizer_engine::result::Rows) -> Option<&str> {
    rows.rows.first()?.first()?.as_deref()
}

/// The answer when part `part` of `reading` is a value no row has, and
/// the model found nothing it could be instead.
pub(super) async fn no_value(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (reading, part): (&ask::Reading, usize),
    cx: &mut AsyncApp,
) -> Option<Nothing> {
    let asked = reading.parts.get(part)?;
    let Source::Value {
        table,
        column,
        value,
        ..
    } = &asked.meaning()?.source
    else {
        return None;
    };
    let place = (table, &**column);
    let why = with_held(this, session, place, (value, &asked.words), cx).await;
    asked_instead(this, why, Some(part), cx)
}

/// The most columns of a table looked at for when its rows are from.
const TIMES: usize = 3;

/// When a table's oldest and newest rows are from, as the model is told
/// it: a line a column of dates or times, personal ones never.
pub(super) async fn spans(
    this: &WeakEntity<Assistant>,
    session: &Session,
    table: &str,
    cx: &mut AsyncApp,
) -> Result<(String, String), String> {
    let ground = session.grounds.ground(&session.catalog);
    let table = ask::table_called(table, &ground)
        .ok_or_else(|| format!("There is no table called {table}."))?;
    let kept_back = |column: &str| {
        let facts = ground.facts.iter().find(|(name, _)| *name == table.name);
        facts
            .and_then(|(_, facts)| facts.column(column))
            .is_some_and(|column| column.personal || column.avoid)
    };
    let columns: Vec<&str> = table
        .columns
        .iter()
        .filter(|c| Family::of(&c.type_name) == Family::Time)
        .map(|c| &*c.name)
        .filter(|name| !kept_back(name))
        .take(TIMES)
        .collect();
    if columns.is_empty() {
        return Err(format!(
            "{} has no column of dates or times to tell by.",
            table.name
        ));
    }
    let now = today();
    let (from, until) = (now.iso(), now.plus_days(1).iso());
    let mut lines = Vec::with_capacity(columns.len());
    let mut said = String::new();
    for column in columns {
        let probe = span_probe(at((&table.name, column)), (&from, &until), session.dialect);
        let asked = (&*probe, 1, "to see when its rows are from");
        let rows = match read_for(this, session, asked, cx).await {
            Ok(rows) if rows.withheld.is_empty() => rows,
            _ => continue,
        };
        let Some([Some(first), Some(last), ..]) = rows.rows.first().map(|row| &**row) else {
            continue;
        };
        if said.is_empty() {
            let short = |day: &str| {
                Day::said(day, now).map_or_else(
                    || day.to_owned(),
                    |day| format!("{} {}", day.short(), day.year),
                )
            };
            said = format!(
                "{} has rows from {} to {}",
                table.name.table,
                short(first),
                short(last)
            );
        }
        lines.push(format!("{column}: from {first} to {last}"));
    }
    if lines.is_empty() {
        return Err(format!(
            "When {}'s rows are from can't be read.",
            table.name
        ));
    }
    Ok((said, format!("{}\n{}", table.name, lines.join("\n"))))
}

/// Some of what a column holds, most first: none where it is kept back.
/// One more than is shown, to know whether there are others.
pub(super) async fn held(
    this: &WeakEntity<Assistant>,
    session: &Session,
    place: (&Name, &str),
    cx: &mut AsyncApp,
) -> Vec<Box<str>> {
    let probe = held_probe(at(place), BESIDE + 1, session.dialect);
    let most = u32::try_from(BESIDE + 1).unwrap_or(u32::MAX);
    let read = read_for(this, session, (&probe, most, "to say what is there"), cx).await;
    read.map_or_else(
        |_| Vec::new(),
        |rows| {
            let cells = rows.rows.into_iter();
            cells.filter_map(|row| row.into_iter().next()?).collect()
        },
    )
}

/// `Why::NoValue`, with some of what the column does hold.
async fn with_held(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (table, column): (&Name, &str),
    (value, words): (&str, &str),
    cx: &mut AsyncApp,
) -> Why {
    let held = held(this, session, (table, column), cx).await;
    Why::NoValue {
        table: table.clone(),
        column: column.into(),
        words: words.into(),
        value: value.into(),
        more: held.len() > BESIDE,
        held: held.into_iter().take(BESIDE).collect(),
    }
}

/// The reason with the questions it leaves, in the person's own words.
fn asked_instead(
    this: &WeakEntity<Assistant>,
    why: Why,
    part: Option<usize>,
    cx: &AsyncApp,
) -> Option<Nothing> {
    let next = this
        .read_with(cx, |assistant, _| {
            Some(why.next(&assistant.turns.last()?.question))
        })
        .ok()
        .flatten()?;
    Some(Nothing { why, next, part })
}

/// No rows, or one row of figures that are all zero or empty.
pub(super) fn found_none(ran: &Ran) -> bool {
    let rows = &ran.listed.rows;
    let zero = |cell: &Option<Box<str>>| {
        cell.as_deref()
            .is_none_or(|text| text.trim().parse::<f64>().is_ok_and(|n| n == 0.))
    };
    ran.withheld.is_empty()
        && (rows.is_empty()
            || (matches!(ran.shape, Shape::Figures(_)) && rows.iter().flatten().all(zero)))
}

/// Why the newest question's query found nothing: each value and time it
/// was read as, looked for on its own.
pub(super) async fn why(
    this: &WeakEntity<Assistant>,
    session: &Session,
    cx: &mut AsyncApp,
) -> Option<Nothing> {
    let (parts, sql) = this
        .read_with(cx, |assistant, _| {
            let asking = assistant.turns.last()?.ask.as_ref()?;
            // The task's own copies: the turn may change while it reads.
            Some((asking.reading.parts.clone(), asking.sql.clone()?))
        })
        .ok()
        .flatten()?;
    let mut met: Vec<Box<str>> = Vec::new();
    for part in &parts {
        let Some(meaning) = part.meaning() else {
            continue;
        };
        match &meaning.source {
            Source::Value {
                table,
                column,
                value,
                ..
            }
            | Source::Code {
                table,
                column,
                value,
            } => {
                if ask::ends_a_range(&sql, column, value) {
                    continue;
                }
                let place = (table, &**column);
                match look(this, session, place, (value, value), cx).await {
                    Look::There(_) => met.push(part.words.clone()),
                    Look::Nowhere => {
                        let looked = (&**value, &*part.words);
                        let why = with_held(this, session, place, looked, cx).await;
                        return asked_instead(this, why, None, cx);
                    }
                    Look::Unread => {}
                }
            }
            Source::Period(period) => {
                match span(this, session, (period, &part.words), &sql, cx).await {
                    Some(Span::Within) => met.push(part.words.clone()),
                    Some(Span::Outside(why)) => return asked_instead(this, why, None, cx),
                    None => {}
                }
            }
            _ => {}
        }
    }
    (met.len() > 1)
        .then(|| asked_instead(this, Why::Apart(met), None, cx))
        .flatten()
}

enum Span {
    /// Some rows are from the time asked about.
    Within,
    Outside(Why),
}

/// Where the rows are in time, by the column the query holds the period
/// against. `None` where it can't be told, or it lies between rows.
async fn span(
    this: &WeakEntity<Assistant>,
    session: &Session,
    (period, words): (&Period, &str),
    sql: &str,
    cx: &mut AsyncApp,
) -> Option<Span> {
    let dialect = this
        .read_with(cx, |assistant, _| assistant.dialect())
        .ok()?;
    let schemas: Vec<&str> = session
        .catalog
        .tables()
        .iter()
        .map(|table: &Table| &*table.name.schema)
        .collect();
    let (from, until) = (period.from.iso(), period.until.iso());
    let (table, column) =
        sequelizer_sql::blanks::held_against(dialect, sql, &from, &session.catalog, &schemas)?;
    let probe = span_probe(
        at((&table.name, &column.name)),
        (&from, &until),
        session.dialect,
    );
    let asked = (&*probe, 1, "to see when there are rows");
    let rows = read_for(this, session, asked, cx).await.ok()?;
    let [first, last, within] = &**rows.rows.first()? else {
        return None;
    };
    // PostgreSQL's word for true, then a lake's, then SQLite's.
    if matches!(within.as_deref(), Some("t" | "true" | "1")) {
        return Some(Span::Within);
    }
    let day = |cell: &Option<Box<str>>| Day::said(cell.as_deref()?, today());
    let (first, last) = (day(first)?, day(last)?);
    let ended = outside(period, first, last)?;
    Some(Span::Outside(Why::NoTime {
        table: table.name.clone(),
        words: words.into(),
        first,
        last,
        ended,
    }))
}

/// Says it as the newest turn's answer.
pub(super) fn say(this: &WeakEntity<Assistant>, nothing: Nothing, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        let told = assistant.asking_mut().map(|asking| {
            let told = told(asking.written.as_deref(), &nothing.why.told());
            asking.nothing = Some(nothing);
            asking.phase = Phase::Done;
            told
        });
        if let Some(told) = told {
            assistant.answered(&told);
        }
        cx.notify();
    })
    // The window closed meanwhile.
    .ok();
}
