//! One finding: what the server does now, what would change and what that
//! costs, and beside it the way to making it so.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, Styled, div, prelude::*, px, relative,
    rgb,
};
use sequelizer_engine::Dialect;
use sequelizer_engine::optimise::{Facts, Finding, Helped, Made, NewIndex, Tried, What, time_said};

use super::page::{card_head, label, page};
use super::{ForQuery, Optimise, OptimiseEvent};
use crate::assets::Icon;
use crate::db::change_sql;
use crate::shell::flat::{card, nothing};
use crate::shell::plan::whole;
use crate::sideways::across;
use crate::theme::Palette;
use crate::theme::size::{RADIUS_SMALL, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::Button;
use crate::{sql_text, units};

/// A query longer than this is cut on the page.
const LINES: usize = 24;

impl Optimise {
    pub(super) fn finding_page(
        &self,
        key: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some((finding, facts)) = self.case(key) else {
            let gone = nothing(
                "It isn\u{2019}t there any more".to_owned(),
                "The statistics were read again, and this no longer stands out.",
                palette,
            );
            return page(
                "optimise-gone",
                "Optimise",
                "",
                Vec::new(),
                vec![gone],
                palette,
            )
            .into_any_element();
        };
        let helped = finding.helps();
        let query = helped.and_then(|helped| facts.query(helped.query));
        let answer = self.answer.as_ref().filter(|answer| answer.is(key));
        let (title, said) = answer.map_or_else(
            || (finding.title().into(), gain_said(finding)),
            // A cheap shared string.
            |answer| (answer.slow.name.clone(), answer.said()),
        );
        let ask = query.filter(|_| self.ai_on(cx)).map(|query| {
            // The press's own copies.
            let (title, sql) = (finding.title(), query.sql.to_string());
            Button::new("ask-about-finding", "Ask about it")
                .icon(Icon::Chat)
                .render(palette)
                .on_click(cx.listener(move |_, _, _, cx| {
                    let title = title.clone().into(); // may be pressed again
                    cx.emit(OptimiseEvent::Ask(title, sql.clone()));
                }))
                .into_any_element()
        });
        let table = finding.table_said();
        let mut body: Vec<AnyElement> = vec![
            div()
                .max_w(px(680.))
                .prose()
                .child(finding.explained())
                .into_any_element(),
        ];
        let trying = self.trying.as_ref().filter(|trying| trying.key == key);
        let outcome = self.outcome(key);
        if let Some(trying) = trying {
            body.push(Self::trying_card(trying, &table, palette, cx));
        } else if let Some(outcome) = outcome {
            let rows = facts
                .table(&finding.schema, &finding.table)
                .map(|table| table.rows);
            body.extend(Self::tried_card(outcome, rows, &table, palette));
        }
        if matches!(finding.what, What::Index(_)) {
            body.extend(self.asking_card(key, cx.weak_entity(), palette));
        }
        match &finding.what {
            // The trial says it all while it runs.
            What::Index(_) if trying.is_some() => {}
            What::Index(index) => {
                // Measured, the estimate has nothing to add.
                let tried = outcome.is_some_and(|outcome| outcome.tried().is_some());
                if let Some(helped) = helped.filter(|helped| !tried && helped.now_ms > 0.) {
                    body.push(figures(helped, palette).into_any_element());
                }
                body.extend(query.map(|query| {
                    query_card((finding, facts), self.dialect(), &query.sql, palette)
                }));
                body.push(costs(index, finding, facts, palette).into_any_element());
            }
            What::Hidden { helped, .. } => {
                body.push(self.rewrite_card(key, finding, facts, helped, palette, cx));
            }
            What::Drop { indexes, .. } => body.push(unread(indexes, palette).into_any_element()),
            What::Vacuum { .. } => body.extend(
                facts
                    .table(&finding.schema, &finding.table)
                    .map(|table| dead(table, palette).into_any_element()),
            ),
        }
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(page(
                "optimise-finding",
                title,
                said,
                ask.into_iter().collect(),
                body,
                palette,
            )))
            // Its steps are the server's findings': an answer goes back.
            .children(
                answer
                    .is_none()
                    .then(|| self.side(key, finding, palette, cx)),
            )
            .into_any_element()
    }

    /// Opens what makes `key` so in Query, for the person to run.
    pub(super) fn open_sql(&self, key: &str, cx: &mut Context<Self>) {
        let Some((finding, facts)) = self.case(key) else {
            return;
        };
        let Some((sql, undo)) = change_sql(self.dialect(), finding) else {
            return;
        };
        let tried = self.outcome(key).and_then(|outcome| {
            let tried = outcome.tried()?;
            Some((outcome.on.as_ref(), tried))
        });
        let helped = finding.helps();
        let makes = Made {
            key: key.into(),
            title: finding.title().into(),
            at: super::now(),
            query: helped.map(|h| h.query).filter(|_| self.is_counted(key)),
            before_ms: helped.map_or(0., |h| h.now_ms),
            expected_ms: helped.map_or(0., |h| h.then_ms),
            calls_a_day: helped.map_or(0., |h| h.calls_a_day),
            undo: undo.as_deref().map(Into::into),
        };
        let for_query = ForQuery {
            sql: with_words(finding, &sql, undo.as_deref(), tried),
            title: finding.title().into(),
            note: note(finding, facts).into(),
            table: Some(finding.table.clone()), // the event's own
            makes: Some(makes),
            rewrites: None,
        };
        cx.emit(OptimiseEvent::Open(Box::new(for_query)));
    }

    /// Whether the server counts the query a finding is for: one only
    /// asked about has no statistics to follow it by.
    fn is_counted(&self, key: &str) -> bool {
        self.found()
            .is_some_and(|found| found.findings.iter().any(|f| f.key() == key))
    }
}

/// The line under a finding's name: what it would give back.
fn gain_said(finding: &Finding) -> String {
    match &finding.what {
        What::Index(_) if finding.saves_ms > 0. => {
            format!("{} a day, from one index.", time_said(finding.saves_ms))
        }
        What::Index(_) => "One index would take it straight to its rows.".to_owned(),
        What::Hidden { .. } if finding.saves_ms > 0. => {
            format!(
                "{} a day. Found from its plan.",
                time_said(finding.saves_ms)
            )
        }
        What::Hidden { .. } => "Found from its plan.".to_owned(),
        What::Drop { .. } => format!("{} back.", units::bytes(finding.gives_back())),
        What::Vacuum { .. } => "Smaller, steadier reads.".to_owned(),
    }
}

/// The SQL with what a person should know over it.
fn with_words(
    finding: &Finding,
    sql: &str,
    undo: Option<&str>,
    tried: Option<(&str, &Tried)>,
) -> String {
    let table = finding.table_said();
    match &finding.what {
        What::Index(_) => {
            let tried = tried.map_or_else(
                || "-- Not tried anywhere yet.".to_owned(),
                |(on, tried)| {
                    format!(
                        "-- Tried on {on}: {} became {}.",
                        time_said(tried.before_ms()),
                        time_said(tried.after_ms())
                    )
                },
            );
            format!(
                "{tried}\n-- CONCURRENTLY: {table} can still be written while it builds.\n{sql}"
            )
        }
        What::Drop { .. } => {
            let undo = undo.unwrap_or_default().replace('\n', "\n-- ");
            format!(
                "-- {}.\n-- One at a time. To undo, run the CREATE INDEX lines below.\n{sql}\n\n-- {undo}\n",
                finding.why()
            )
        }
        What::Vacuum { .. } => format!("-- {}. It blocks nobody.\n{sql}", finding.why()),
        What::Hidden { .. } => sql.to_owned(),
    }
}

/// Said under the editor before the change is run.
fn note(finding: &Finding, facts: &Facts) -> String {
    match &finding.what {
        What::Index(index) => format!(
            "About {} more on disk. Optimise follows the query and says whether it helped.",
            units::bytes(index.bytes)
        ),
        What::Drop { .. } => format!(
            "{} back, and each change to {} writes less.",
            units::bytes(finding.gives_back()),
            finding.table_said()
        ),
        What::Vacuum { by_itself_at, .. } => {
            let size = facts
                .table(&finding.schema, &finding.table)
                .map_or_else(String::new, |t| {
                    format!("{} to go through. ", units::bytes(t.bytes))
                });
            by_itself_at.map_or_else(
                || format!("{size}The server won\u{2019}t start by itself."),
                |at| format!("{size}The server would start by itself at {at:.0}%."),
            )
        }
        What::Hidden { .. } => String::new(),
    }
}

/// How long it takes now, with the change, and how often it is asked.
fn figures(helped: &Helped, palette: &Palette) -> Div {
    let times = units::grouped(whole(helped.calls_a_day));
    div()
        .flex()
        .gap(px(S3))
        .child(figure(
            "Now",
            &time_said(helped.now_ms),
            "each time",
            palette.work_text,
            palette,
        ))
        .child(figure(
            "With it",
            &time_said(helped.then_ms),
            "each time, estimated",
            palette.ok,
            palette,
        ))
        .child(figure(
            "Asked for",
            &times,
            "times a day",
            palette.work_text,
            palette,
        ))
}

pub(super) fn figure(
    over: &'static str,
    value: &str,
    under: &'static str,
    ink: u32,
    palette: &Palette,
) -> Div {
    let quiet = |text: &'static str| div().small().text_color(rgb(palette.muted)).child(text);
    card(palette)
        .flex_1()
        .min_w_0()
        .p(px(S4))
        .child(quiet(over))
        .child(
            div()
                .heading()
                .tabular()
                .truncate()
                .text_color(rgb(ink))
                .child(value.to_owned()),
        )
        .child(quiet(under))
}

/// The query, and how many rows it reads for those it returns.
fn query_card(
    (finding, facts): (&Finding, &Facts),
    dialect: Dialect,
    sql: &str,
    palette: &Palette,
) -> AnyElement {
    let rows = facts
        .table(&finding.schema, &finding.table)
        .map(|table| table.rows);
    let kept = finding.helps().and_then(|helped| {
        let scans = &facts.query(helped.query)?.scans;
        let scan = scans.iter().find(|scan| {
            scan.whole && (&scan.schema, &scan.table) == (&finding.schema, &finding.table)
        });
        scan.map(|scan| whole(scan.kept))
    });
    let bars = rows.zip(kept).map(|(rows, kept)| {
        div()
            .p(px(S4))
            .border_t_1()
            .border_color(rgb(palette.line))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(bar("Reads", rows, rows, palette.red, palette))
            .child(bar("Needs", kept, rows, palette.ok, palette))
    });
    card(palette)
        .child(sql_block(dialect, sql, palette))
        .children(bars)
        .into_any_element()
}

/// SQL on its card, scrolled sideways where a line is long.
pub(super) fn sql_block(dialect: Dialect, sql: &str, palette: &Palette) -> AnyElement {
    let more = sql.lines().count().saturating_sub(LINES);
    across(
        "optimise-sql",
        div()
            .p(px(S4))
            .children(sql_text::lines(sql, dialect, LINES, palette))
            .when(more > 0, |d| {
                d.child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(format!("{more} more lines")),
                )
            }),
    )
    .into_any_element()
}

/// `n` rows of `most`, drawn to scale.
pub(super) fn bar(label: &'static str, n: u64, most: u64, ink: u32, palette: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S3))
        .child(
            div()
                .w(px(52.))
                .flex_none()
                .text_color(rgb(palette.muted))
                .child(label),
        )
        .child(
            div().flex_1().h(px(8.)).child(
                div()
                    .h_full()
                    .min_w(px(2.))
                    .w(relative(units::fraction(n, most)))
                    .rounded(px(RADIUS_SMALL))
                    .bg(rgb(ink)),
            ),
        )
        .child(
            div()
                .w(px(120.))
                .flex_none()
                .text_right()
                .tabular()
                .child(units::count(n, "row", "rows")),
        )
}

/// A line of a card: what, and its figure at the right.
fn line(at: usize, said: &str, figure: String, palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .py(px(S3))
        .flex()
        .gap(px(S3))
        .when(at > 0, |d| d.border_t_1().border_color(rgb(palette.line)))
        .child(div().flex_1().min_w_0().truncate().child(said.to_owned()))
        .child(
            div()
                .flex_none()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(figure),
        )
}

fn costs(index: &NewIndex, finding: &Finding, facts: &Facts, palette: &Palette) -> Div {
    let table = finding.table_said();
    let mut lines = vec![
        (
            "Space on disk".to_owned(),
            format!("about {}", units::bytes(index.bytes)),
        ),
        (
            format!("Each change to {table}"),
            "writes one more index".to_owned(),
        ),
    ];
    let also = index.helped.iter().skip(1).filter_map(|helped| {
        let query = facts.query(helped.query)?;
        Some((
            format!("Also helps {}", query.about()),
            format!("{} a day", time_said(helped.saves_ms())),
        ))
    });
    lines.extend(also);
    let rows = lines
        .into_iter()
        .map(|(said, figure)| line(1, &said, figure, palette));
    card(palette)
        .child(card_head("What it costs", "", palette))
        .children(rows)
}

/// The indexes nothing reads, each with its size.
fn unread(indexes: &[sequelizer_engine::optimise::Index], palette: &Palette) -> Div {
    let rows = indexes.iter().map(|index| {
        div()
            .px(px(S4))
            .py(px(S3))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .child(div().mono().truncate().child(index.name.to_string()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(index.columns.join(", ")),
            )
            .child(label("Never read", false, palette))
            .child(
                div()
                    .w(px(72.))
                    .flex_none()
                    .text_right()
                    .tabular()
                    .child(units::bytes(index.bytes)),
            )
    });
    card(palette)
        .child(card_head(
            "What goes",
            "No key or rule stands on any of them",
            palette,
        ))
        .children(rows)
}

/// A table's dead rows beside its live ones.
fn dead(table: &sequelizer_engine::optimise::Table, palette: &Palette) -> Div {
    let most = table.rows + table.dead;
    card(palette)
        .p(px(S4))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(bar("Live", table.rows, most, palette.ok, palette))
        .child(bar("Dead", table.dead, most, palette.red, palette))
}
