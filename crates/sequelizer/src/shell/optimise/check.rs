//! One query looked at: whether it could be faster, from how the server
//! would run it. It isn't run. On its own page with a place to paste one,
//! and under a query tab's editor for the statement there.

use std::rc::Rc;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::health::Statement;
use sequelizer_engine::optimise::{Facts, Finding, check, time_said};
use sequelizer_engine::plan::{Explain, Plan};

use super::trial::check_row;
use crate::assets::Icon;
use crate::db::Connection;
use crate::editor::{EditorEvent, Source, SqlEditor};
use crate::shell::flat::card;
use crate::shell::plan::whole;
use crate::shell::questions::reader::Reader;
use crate::theme::size::{ICON, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon};
use crate::units;

const EDITOR: f32 = 240.;
/// The steps of a plan said when nothing is worth changing.
const STEPS: usize = 6;
const DAY_SECS: f64 = 86_400.;

pub(in crate::shell) enum CheckEvent {
    /// Look at this finding on its page.
    Look(Rc<(Finding, Facts)>),
}

enum State {
    Blank,
    Asking,
    Failed(SharedString),
    Read {
        found: Vec<Rc<(Finding, Facts)>>,
        plan: Box<Plan>,
        /// The tables it reads from end to end.
        whole: Vec<Box<str>>,
    },
}

pub(in crate::shell) struct CheckView {
    reader: Entity<Reader>,
    /// A place to paste one, on its own page only.
    editor: Option<(Entity<SqlEditor>, Subscription)>,
    state: State,
    /// The one thing found is looked at straight away.
    straight: bool,
    asking: Option<Task<()>>,
}

impl EventEmitter<CheckEvent> for CheckView {}

impl CheckView {
    pub(in crate::shell) fn new(
        reader: Entity<Reader>,
        with_editor: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = with_editor.then(|| {
            let editor = cx.new(|cx| SqlEditor::new("", cx));
            let events = cx.subscribe(&editor, |view, editor, event: &EditorEvent, cx| {
                // Every way of running it checks it here: nothing runs.
                if let EditorEvent::Run(range) | EditorEvent::Explain(range, _) = event {
                    let sql = editor.read(cx).slice(range.clone()).to_owned();
                    view.ask(&sql, None, cx);
                }
            });
            (editor, events)
        });
        Self {
            reader,
            editor,
            state: State::Blank,
            straight: false,
            asking: None,
        }
    }

    /// One whose only finding is shown as soon as it is there.
    pub(super) fn straight(reader: Entity<Reader>, cx: &mut Context<Self>) -> Self {
        Self {
            straight: true,
            ..Self::new(reader, false, cx)
        }
    }

    pub(super) fn set_source(&self, source: Source, cx: &mut Context<Self>) {
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.set_source(source, cx));
        }
    }

    /// Whether it is still being looked into.
    pub(super) const fn is_asking(&self) -> bool {
        matches!(self.state, State::Asking)
    }

    /// Types `sql` in and checks it.
    pub(super) fn paste(&mut self, sql: &str, cx: &mut Context<Self>) {
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.replace_all(sql, cx));
        }
        self.ask(sql, None, cx);
    }

    /// Looks into `sql`, which took `ms` when it was last run, if that is
    /// known.
    pub(in crate::shell) fn ask(&mut self, sql: &str, ms: Option<f64>, cx: &mut Context<Self>) {
        let sql: Box<str> = sql.trim().trim_end_matches(';').into();
        if sql.is_empty() {
            return;
        }
        let reader = self.reader.downgrade();
        self.state = State::Asking;
        self.asking = Some(cx.spawn(async move |view, cx| {
            let state = match Reader::open(&reader, cx).await {
                Ok(connection) => look_into(&connection, sql, ms.unwrap_or(0.))
                    .await
                    .unwrap_or_else(|error| State::Failed(error.to_string().into())),
                Err(why) => State::Failed(why),
            };
            view.update(cx, |view, cx| {
                view.state = state;
                if let State::Read { found, .. } = &view.state
                    && let ([only], true) = (&**found, view.straight)
                {
                    cx.emit(CheckEvent::Look(Rc::clone(only)));
                }
                cx.notify();
            })
            // Closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    fn found_row(
        at: usize,
        found: &Rc<(Finding, Facts)>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let look = Rc::clone(found);
        let (finding, _) = &**found;
        let gain = finding.helps().filter(|helped| helped.now_ms > 0.);
        let gain = gain.map(|helped| {
            format!(
                "{} could be {}",
                time_said(helped.now_ms),
                time_said(helped.then_ms)
            )
        });
        div()
            .p(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .when(at > 0, |d| d.border_t_1().border_color(rgb(palette.line)))
            .child(icon(Icon::Gauge, ICON, palette.accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().semibold().truncate().child(finding.title()))
                    .child(
                        div()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child(finding.why()),
                    ),
            )
            .children(gain.map(|gain| div().flex_none().tabular().child(gain)))
            .child(
                Button::new(("check-look", at), "Look at it")
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(move || format!("check-look-{at}"))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(CheckEvent::Look(Rc::clone(&look)));
                    })),
            )
            .into_any_element()
    }

    fn answer(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let quiet = |said: SharedString, ink: u32| {
            div().text_color(rgb(ink)).child(said).into_any_element()
        };
        match &self.state {
            State::Blank => None,
            State::Asking => Some(quiet(
                "Looking into how it would run\u{2026}".into(),
                palette.muted,
            )),
            // A cheap shared string.
            State::Failed(why) => Some(quiet(why.clone(), palette.danger)),
            State::Read { found, plan, whole } if found.is_empty() => {
                Some(as_it_is(plan, whole, palette))
            }
            State::Read { found, .. } => {
                let rows = found
                    .iter()
                    .enumerate()
                    .map(|(at, found)| Self::found_row(at, found, palette, cx));
                Some(card(palette).children(rows).into_any_element())
            }
        }
    }
}

/// How the server would run `sql`, and what would make it faster.
/// Planned first: a statement that can't be says why.
async fn look_into(
    connection: &Connection,
    sql: Box<str>,
    ms: f64,
) -> Result<State, sequelizer_pg::Error> {
    // Both requests keep the text.
    let plan = connection.explain(sql.clone(), Explain::Plan).await?;
    let asked = Statement {
        id: 0,
        login: Box::default(),
        query: sql,
        calls: 1,
        total_ms: ms,
        rows: 0,
    };
    let facts = super::facts_of(connection, vec![asked], DAY_SECS, ms).await?;
    let found = check(&facts).into_iter();
    let scans = facts.queries.iter().flat_map(|query| &query.scans);
    let mut whole: Vec<Box<str>> = scans
        .filter(|scan| scan.whole)
        .map(|scan| scan.table.clone()) // kept once the facts are gone
        .collect();
    whole.sort_unstable();
    whole.dedup();
    Ok(State::Read {
        // Each finding is opened with the facts it came from.
        found: found
            .map(|finding| Rc::new((finding, facts.clone())))
            .collect(),
        plan: Box::new(plan),
        whole,
    })
}

/// Why nothing is worth changing, for a query that reads all of `whole`.
fn why_not(whole: &[Box<str>]) -> String {
    match whole {
        [] => "It goes to the rows it needs as directly as it can.".to_owned(),
        [table] => {
            format!("It reads every row of {table}. An index would take about as long here.")
        }
        [first @ .., last] => format!(
            "It reads every row of {} and {last}. An index would take about as long here.",
            first.join(", ")
        ),
    }
}

/// Nothing to change: what the server does for it, step by step.
fn as_it_is(plan: &Plan, whole_tables: &[Box<str>], palette: &Palette) -> AnyElement {
    let rows = plan.steps.iter().take(STEPS).enumerate().map(|(at, step)| {
        let said = match &step.plain.how {
            Some(how) => format!("{}, {how}", step.plain.does),
            None => step.plain.does.to_string(),
        };
        let rows = units::count(whole(step.estimated_rows), "row", "rows");
        check_row(at, true, said, format!("about {rows}"), palette)
    });
    div()
        .flex()
        .flex_col()
        .gap(px(S3))
        .child(
            div()
                .child(div().title().child("Nothing worth changing"))
                .child(
                    div()
                        .text_color(rgb(palette.muted))
                        .child(why_not(whole_tables)),
                ),
        )
        .child(card(palette).children(rows))
        .into_any_element()
}

impl Render for CheckView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let answer = self.answer(palette, cx);
        if self.straight {
            return div().children(answer).into_any_element();
        }
        let Some((editor, _)) = &self.editor else {
            // Under a query's editor: scrolled in the room there is.
            return div()
                .id("check-here")
                .debug_selector(|| "check-here".to_owned())
                .size_full()
                .overflow_y_scroll()
                .bg(rgb(palette.work))
                .p(px(S4))
                .children(answer)
                .into_any_element();
        };
        let blank = editor.read(cx).is_blank();
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                card(palette)
                    .child(
                        div()
                            .h(px(EDITOR))
                            // An entity handle is a cheap reference.
                            .child(editor.clone()),
                    )
                    .child(
                        div()
                            .px(px(S3))
                            .py(px(S2))
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .border_t_1()
                            .border_color(rgb(palette.line))
                            .child(
                                Button::new("check-now", "Check it")
                                    .kind(Kind::Primary)
                                    .icon(Icon::Gauge)
                                    .keys("⌘↵")
                                    .disabled(blank)
                                    .render(palette)
                                    .debug_selector(|| "check-now".to_owned())
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        if let Some((editor, _)) = &view.editor {
                                            let sql = editor.read(cx).text().to_owned();
                                            view.ask(&sql, None, cx);
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .pl(px(S1))
                                    .text_color(rgb(palette.muted))
                                    .child("It is planned, never run."),
                            ),
                    ),
            )
            .children(answer)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_read_whole_is_never_called_direct() {
        assert!(why_not(&[]).contains("directly"));
        let one = why_not(&["orders".into()]);
        assert!(one.contains("every row of orders") && !one.contains("directly"));
        let two = why_not(&["items".into(), "orders".into()]);
        assert!(two.contains("items and orders"), "{two}");
    }
}
