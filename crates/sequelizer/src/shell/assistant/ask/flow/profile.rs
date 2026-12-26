//! A table's overview, asked for in words ("give me an overview of
//! orders"): three reads laid out by code (counts, rows a month, the main
//! breakdowns), through the AI's read-only session and audited; then,
//! where AI privacy sends rows, a few sentences on what stands out.

use std::time::Instant;

use gpui::{AsyncApp, WeakEntity};
use sequelizer_context::Name;
use sequelizer_context::ask::overview::{self, MONTHS_SHOWN, OVERVIEW_RULES, Overview};
use sequelizer_pg::table_overview;

use super::{asking, failed, millis, one_shot, read_for, record, set_phase};
use crate::shell::assistant::ask::{Phase, Profiled, Session, Step};
use crate::shell::assistant::thinking::Words;
use crate::shell::assistant::{Assistant, State};

/// Why each read is audited.
const WHY: &str = "for an overview the person asked for";

/// Reads `name`'s overview into the newest turn.
pub(in crate::shell::assistant) async fn overview(
    this: &WeakEntity<Assistant>,
    session: &Session,
    name: &Name,
    cx: &mut AsyncApp,
) -> State {
    let Some(table) = session.catalog.get(name) else {
        failed(this, "That table isn't in the catalog any more.", cx);
        return State::Done;
    };
    let ground = session.grounds.ground(&session.catalog);
    let facts = ground.facts.iter().find(|(n, _)| n == name).map(|(_, f)| f);
    let mut plan = overview::plan(table, facts);
    // Where the engine can't read a sample, it isn't said to be one.
    plan.sample = plan
        .sample
        .filter(|p| !session.dialect.sample(*p).is_empty());
    set_phase(this, Phase::Running, "Reading the table…", cx);
    let started = Instant::now();
    let mut profile = Overview::default();
    match read_for(
        this,
        session,
        (&table_overview::counts(&plan, session.dialect), 1, WHY),
        cx,
    )
    .await
    {
        Ok(rows) => {
            let row: Vec<Option<&str>> = rows
                .rows
                .first()
                .map_or_else(Vec::new, |row| row.iter().map(Option::as_deref).collect());
            profile.read_counts(&plan, &row);
        }
        Err(why) => {
            failed(this, &format!("It couldn't read {name}: {why}"), cx);
            return State::Done;
        }
    }
    let mut reads = 1;
    if let Some(sql) = table_overview::months(&plan, session.dialect) {
        // Without months the overview still stands.
        if let Ok(rows) = read_for(this, session, (&sql, u32::from(MONTHS_SHOWN), WHY), cx).await {
            profile.read_months(&pairs(&rows));
            reads += 1;
        }
    }
    for (column, sql) in table_overview::groups(&plan, session.dialect) {
        // A breakdown that can't be read is left out.
        if let Ok(rows) = read_for(this, session, (&sql, 16, WHY), cx).await {
            profile.read_group(column, &pairs(&rows));
            reads += 1;
        }
    }
    let boxed = |lines: Vec<String>| lines.into_iter().map(String::into_boxed_str).collect();
    let next: Vec<Box<str>> = boxed(overview::next_questions(&plan, &session.catalog));
    let related: Vec<Box<str>> = boxed(overview::related(table, &session.catalog));
    let with_values = super::sent_now(this, session, cx) > 0;
    let told = profile.text(with_values);
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            asking.trail.push(Step::done(
                format!("Read {} on {}: {reads} queries", name.table, session.on),
                millis(started),
            ));
            asking.overview = Some(Box::new(Profiled {
                overview: profile,
                next,
                related,
            }));
        }
        cx.notify();
    })
    .ok();
    if !with_values {
        said(this, &told, "", cx);
        return State::Done;
    }
    set_phase(this, Phase::Summing, "Looking at what stands out…", cx);
    let started = Instant::now();
    let request = format!("The question: {}\n\n{told}", session.question);
    let (_, stepped) = one_shot(
        this,
        session,
        OVERVIEW_RULES,
        asking(&request),
        Words::Summary,
        cx,
    )
    .await;
    match stepped {
        Ok(stepped) => {
            record(
                this,
                session,
                "Said what stands out",
                started,
                stepped.spend,
                cx,
            )
            .await;
            said(this, &told, stepped.text.trim(), cx);
        }
        // The overview stands without sentences.
        Err(_) => said(this, &told, "", cx),
    }
    State::Done
}

/// Ends the overview: its sentences shown, and the conversation told what
/// was found, so a follow-up builds on it.
fn said(this: &WeakEntity<Assistant>, told: &str, summary: &str, cx: &mut AsyncApp) {
    this.update(cx, |assistant, cx| {
        if let Some(asking) = assistant.asking_mut() {
            summary.clone_into(&mut asking.summary);
            asking.phase = Phase::Done;
        }
        let said = if summary.is_empty() {
            told.to_owned()
        } else {
            format!("{told}\n{summary}")
        };
        assistant.answered(&said);
        cx.notify();
    })
    .ok();
}

/// Two-column rows as pairs.
fn pairs(rows: &sequelizer_engine::result::Rows) -> Vec<(Option<&str>, Option<&str>)> {
    rows.rows
        .iter()
        .map(|row| {
            (
                row.first().and_then(Option::as_deref),
                row.get(1).and_then(Option::as_deref),
            )
        })
        .collect()
}
