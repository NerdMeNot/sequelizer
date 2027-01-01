//! An index tried where nothing depends on it: how far the trial has got,
//! and what it showed.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, Task, div,
    prelude::*, px, relative, rgb,
};
use sequelizer_engine::optimise::{Facts, Finding, Trial, TrialStep, Tried, What, time_said};
use sequelizer_store::SavedConnection;

use super::given::{Then, missing};
use super::ground::{connect, ground};
use super::{Optimise, OptimiseEvent};
use crate::assets::Icon;
use crate::db::{Connection, trial_index_sql};
use crate::io::Io;
use crate::shell::flat::card;
use crate::theme::Palette;
use crate::theme::size::{ICON, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, dot, icon};
use crate::units;

/// The query is run this many times each way.
const RUNS: usize = 20;
/// Other queries on the table a trial is judged by.
const OTHERS: usize = 5;
const DOT: f32 = 9.;

/// The trial running now: one at a time.
pub(super) struct Trying {
    pub key: String,
    pub on: SharedString,
    /// Where it runs, if that is a saved connection, and what it runs:
    /// for the audit log.
    saved: Option<Box<SavedConnection>>,
    sql: String,
    others: usize,
    heard: Heard,
    /// Its own connection, once open: Stop ends what runs there.
    connection: Option<Connection>,
    _task: Task<()>,
}

impl Trying {
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) const fn is_open(&self) -> bool {
        self.connection.is_some()
    }

    /// Each thing the trial does, whether it is done, and its figure.
    fn doings(&self, table: &str) -> [(String, bool, Option<String>); 5] {
        let Heard {
            before,
            before_ms,
            built_ms,
            after,
            after_ms,
            undoing,
        } = self.heard;
        let counted = |n: usize| (n > 0).then(|| format!("{n} of {RUNS}"));
        [
            (
                format!("Run the query {RUNS} times as it is"),
                before_ms.is_some(),
                before_ms
                    .map(|ms| format!("{} each", time_said(ms)))
                    .or_else(|| counted(before)),
            ),
            (
                "Build the index".to_owned(),
                built_ms.is_some(),
                built_ms.map(time_said),
            ),
            (
                format!("Run it {RUNS} times again"),
                after_ms.is_some(),
                after_ms
                    .map(|ms| format!("{} each", time_said(ms)))
                    .or_else(|| counted(after)),
            ),
            (
                match self.others {
                    0 => format!("No other query on {table} to hold it against"),
                    1 => format!("Run the other query on {table}, to see it got no slower"),
                    n => format!("Run the {n} other queries on {table}, to see none got slower"),
                },
                undoing,
                None,
            ),
            (format!("Put {} back as it was", self.on), false, None),
        ]
    }
}

/// What the trial has said so far.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Heard {
    before: usize,
    before_ms: Option<f64>,
    built_ms: Option<f64>,
    after: usize,
    after_ms: Option<f64>,
    undoing: bool,
}

impl Heard {
    const fn with(self, step: TrialStep) -> Self {
        match step {
            TrialStep::Before(before) => Self { before, ..self },
            TrialStep::Building { before_ms } => Self {
                before_ms: Some(before_ms),
                ..self
            },
            TrialStep::Built { took_ms } => Self {
                built_ms: Some(took_ms),
                ..self
            },
            TrialStep::After(after) => Self { after, ..self },
            TrialStep::Others { after_ms } => Self {
                after_ms: Some(after_ms),
                ..self
            },
            TrialStep::Undoing => Self {
                undoing: true,
                ..self
            },
        }
    }
}

/// How a trial ended.
pub(super) struct Outcome {
    pub on: SharedString,
    pub result: Result<Tried, SharedString>,
}

impl Outcome {
    pub(super) fn tried(&self) -> Option<&Tried> {
        self.result.as_ref().ok()
    }

    pub(super) fn helped(&self) -> bool {
        self.tried().is_some_and(Tried::helped)
    }
}

/// What to try for `finding`, an index, judged by the query it helps
/// most.
fn trial_of(finding: &Finding, facts: &Facts) -> Option<Trial> {
    let What::Index(index) = &finding.what else {
        return None;
    };
    let query = facts.query(index.helped.first()?.query)?;
    let reads = |scan: &sequelizer_engine::optimise::Scan| {
        (&scan.schema, &scan.table) == (&finding.schema, &finding.table)
    };
    let others = facts
        .queries
        .iter()
        .filter(|other| other.id != query.id && other.scans.iter().any(reads))
        .take(OTHERS);
    // The trial's own copies: it runs on another thread.
    Some(Trial {
        schema: finding.schema.clone(),
        table: finding.table.clone(),
        index: index.clone(),
        query: query.clone(),
        others: others.cloned().collect(),
    })
}

impl Optimise {
    pub(super) fn outcome(&self, key: &str) -> Option<&Outcome> {
        let mut outcomes = self.outcomes.iter();
        outcomes
            .find(|(of, _)| of == key)
            .map(|(_, outcome)| outcome)
    }

    /// The connection a change would be tried over.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn tries_on(
        &self,
        cx: &Context<Self>,
    ) -> Option<Task<Result<Connection, SharedString>>> {
        let place = self.place.as_ref()?;
        let opening = connect(&ground(place, &self.siblings)?, place, cx);
        Some(cx.spawn(async move |_, _| opening.await))
    }

    /// Tries the index `key` asks for.
    pub(super) fn try_it(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.trying.is_some() {
            return;
        }
        let trial = self
            .case(key)
            .and_then(|(finding, facts)| trial_of(finding, facts));
        let place = self.place.as_ref();
        let ground = place.and_then(|place| ground(place, &self.siblings));
        let (Some(mut trial), Some(place), Some(ground)) = (trial, place, ground) else {
            return;
        };
        trial.query.given = self.given(key);
        let opening = connect(&ground, place, cx);
        let sql = trial_index_sql(self.dialect(), &trial.schema, &trial.table, &trial.index);
        let others = trial.others.len();
        let task = cx.spawn(async move |view, cx| {
            let result = match opening.await {
                Ok(connection) => {
                    let (mut steps, tried) = connection.try_index(trial);
                    // Asked at once: its steps are heard while it runs.
                    let tried = cx.background_executor().spawn(tried);
                    // Told apart from the trial: Stop needs a handle on it.
                    let kept = view.update(cx, |view, _| {
                        if let Some(trying) = &mut view.trying {
                            trying.connection = Some(connection);
                        }
                    });
                    if kept.is_err() {
                        return;
                    }
                    while let Some(step) = steps.recv().await {
                        let told = view.update(cx, |view, cx| {
                            if let Some(trying) = &mut view.trying {
                                trying.heard = trying.heard.with(step);
                                cx.notify();
                            }
                        });
                        if told.is_err() {
                            return;
                        }
                    }
                    tried
                        .await
                        .map_err(|error| (missing(&error), error.to_string()))
                }
                Err(why) => Err((None, why.to_string())),
            };
            view.update(cx, |view, cx| {
                // Stopped: that was said and kept then.
                let Some(trying) = view.trying.take() else {
                    return;
                };
                let outcome = match &result {
                    Ok(tried) => format!(
                        "tried and rolled back: {} became {}",
                        time_said(tried.before_ms()),
                        time_said(tried.after_ms())
                    ),
                    Err((_, why)) => format!("error: {why}"),
                };
                cx.emit(OptimiseEvent::Tried {
                    on: trying.saved,
                    sql: trying.sql,
                    outcome,
                });
                let (key, on) = (trying.key, trying.on);
                match result {
                    Err((Some(missing), _)) => {
                        view.ask_what(key, missing, Then::Try, cx);
                    }
                    result => {
                        let result = result.map_err(|(_, why)| why.into());
                        view.outcomes.push((key, Outcome { on, result }));
                    }
                }
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        });
        self.trying = Some(Trying {
            key: key.to_owned(),
            on: ground.name,
            saved: ground.saved,
            sql,
            others,
            heard: Heard::default(),
            connection: None,
            _task: task,
        });
        self.outcomes.retain(|(of, _)| of != key);
        cx.notify();
    }

    /// Stops the trial: what runs is ended, and its transaction with it.
    fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(trying) = self.trying.take() else {
            return;
        };
        if let Some(connection) = &trying.connection {
            // Detached on purpose: the server puts itself back whether or
            // not anyone waits for it.
            drop(connection.cancel(cx.global::<Io>()));
            cx.emit(OptimiseEvent::Tried {
                on: trying.saved,
                sql: trying.sql,
                outcome: "stopped and rolled back".to_owned(),
            });
        }
        let on = trying.on;
        let result = Err(format!("Stopped. {} is as it was.", capital(&on)).into());
        self.outcomes.push((trying.key, Outcome { on, result }));
        cx.notify();
    }

    /// The trial as it goes: each thing it does, done, under way or still
    /// to come, all there from the start so nothing moves.
    pub(super) fn trying_card(
        trying: &Trying,
        table: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let rows = trying.doings(table);
        let now = rows.iter().position(|(_, done, _)| !done);
        let rows = rows
            .into_iter()
            .enumerate()
            .map(|(at, (said, done, beside))| {
                let current = now == Some(at);
                let ink = if done || current {
                    palette.work_text
                } else {
                    palette.muted
                };
                div()
                    .h(px(38.))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .text_color(rgb(ink))
                    .child(
                        div()
                            .size(px(ICON))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if done {
                                icon(Icon::Check, 14., palette.ok).into_any_element()
                            } else {
                                let ink = if current {
                                    palette.accent
                                } else {
                                    palette.strong
                                };
                                dot(ink, 7.).into_any_element()
                            }),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(said))
                    .children(
                        beside
                            .map(|text| div().tabular().text_color(rgb(palette.muted)).child(text)),
                    )
            });
        let stop = div()
            .p(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .child(
                Button::new("trial-stop", "Stop")
                    .icon(Icon::Stop)
                    .render(palette)
                    .debug_selector(|| "trial-stop".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.stop(cx))),
            )
            .child(
                div()
                    .text_color(rgb(palette.muted))
                    .child(format!("Stopping also puts {} back.", trying.on)),
            );
        card(palette)
            .child(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .semibold()
                    .child(format!("On {} now", trying.on)),
            )
            .children(rows)
            .child(stop)
            .into_any_element()
    }

    /// What a trial showed: every run as a dot, and what was checked.
    pub(super) fn tried_card(
        outcome: &Outcome,
        here: Option<u64>,
        table: &str,
        palette: &Palette,
    ) -> Vec<AnyElement> {
        let tried = match &outcome.result {
            Ok(tried) => tried,
            Err(why) => {
                let said = card(palette)
                    .p(px(S4))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(icon(Icon::Alert, ICON, palette.warning))
                    .child(div().flex_1().min_w_0().child(why.clone())); // cheap
                return vec![said.into_any_element()];
            }
        };
        let (before, after) = (tried.before_ms(), tried.after_ms());
        let title = if tried.helped() {
            format!(
                "{} faster: {} became {}",
                times(tried.faster()),
                time_said(before),
                time_said(after)
            )
        } else if tried.used == 0 {
            "It wouldn\u{2019}t be used".to_owned()
        } else {
            format!(
                "Hardly any faster: {} became {}",
                time_said(before),
                time_said(after)
            )
        };
        let on = &outcome.on;
        let size = units::grouped(tried.rows);
        let said = match here.filter(|rows| *rows > 0) {
            Some(rows) if rows > tried.rows.saturating_mul(2) => format!(
                "{} has {size} rows of {table} and this environment {}. A whole read costs \
                 more there, so expect at least as much.",
                capital(on),
                units::grouped(rows)
            ),
            _ => format!(
                "{} has {size} rows of {table}. Expect much the same.",
                capital(on)
            ),
        };
        let dots = card(palette)
            .p(px(S4))
            .child(div().title().child(title))
            .child(div().text_color(rgb(palette.muted)).child(said))
            .child(plot(tried, palette));
        vec![dots.into_any_element(), checks(tried, on, table, palette)]
    }
}

/// `name` to begin a sentence with.
pub(super) fn capital(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// "70 times", "2.5 times".
fn times(faster: f64) -> String {
    if faster >= 9.95 {
        format!(
            "{} times",
            units::grouped(crate::shell::plan::whole(faster))
        )
    } else {
        format!("{faster:.1} times")
    }
}

/// Each run as a dot at its time: before over after, on one scale.
fn plot(tried: &Tried, palette: &Palette) -> Div {
    let most = tried.before.iter().chain(&tried.after).copied();
    let most = most.fold(0., f64::max);
    let row = |label: &'static str, runs: &[f64], ink: u32| {
        let dots = runs.iter().map(|ms| {
            div()
                .absolute()
                .top(px(0.))
                .left(relative(units::fraction_of(*ms, most) * 0.97))
                .size(px(DOT))
                .rounded_full()
                .bg(rgb(ink))
                .opacity(0.55)
        });
        div()
            .h(px(28.))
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
                div()
                    .flex_1()
                    .h(px(DOT))
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top(px((DOT - 1.) / 2.))
                            .w_full()
                            .h(px(1.))
                            .bg(rgb(palette.line)),
                    )
                    .children(dots),
            )
    };
    div()
        .mt(px(S3))
        .child(row("Before", &tried.before, palette.red))
        .child(row("After", &tried.after, palette.ok))
        .child(
            div()
                .pt(px(S1))
                .small()
                .text_color(rgb(palette.muted))
                .child(format!(
                    "Each dot is one run, from 0 to {}.",
                    time_said(most)
                )),
        )
}

/// What was looked at besides the time, each with its answer.
fn checks(tried: &Tried, on: &str, table: &str, palette: &Palette) -> AnyElement {
    let (used, runs) = (tried.used, tried.after.len());
    let others = tried.others.len();
    let slower = tried.slower();
    let mut said = vec![(
        used == runs,
        if used == runs {
            "The server chose the new index every time".to_owned()
        } else {
            "The server didn\u{2019}t always choose the new index".to_owned()
        },
        format!("{used} of {runs}"),
    )];
    if others > 0 {
        said.push((
            slower == 0,
            match (slower, others) {
                (0, 1) => format!("The other query on {table} is as fast as before"),
                (0, n) => format!("The {n} other queries on {table} are as fast as before"),
                (1, _) => format!("One other query on {table} got slower"),
                (n, _) => format!("{n} other queries on {table} got slower"),
            },
            format!("{} of {others}", others - slower),
        ));
    }
    said.push((
        true,
        format!("It took {} to build", time_said(tried.built_ms)),
        units::bytes(tried.bytes),
    ));
    said.push((
        true,
        format!("{} is back as it was", capital(on)),
        "undone".to_owned(),
    ));
    let rows = said
        .into_iter()
        .enumerate()
        .map(|(at, (good, text, beside))| check_row(at, good, text, beside, palette));
    card(palette).children(rows).into_any_element()
}

/// One thing checked: whether it holds, and the figure for it.
pub(super) fn check_row(
    at: usize,
    good: bool,
    text: String,
    beside: String,
    palette: &Palette,
) -> Div {
    let mark = if good {
        icon(Icon::Check, 14., palette.ok)
    } else {
        icon(Icon::Alert, 14., palette.warning)
    };
    div()
        .min_h(px(38.))
        .px(px(S4))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .when(at > 0, |d| d.border_t_1().border_color(rgb(palette.line)))
        .child(mark)
        .child(div().flex_1().min_w_0().child(text))
        .child(
            div()
                .flex_none()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(beside),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trials_steps_add_up() {
        let steps = [
            TrialStep::Before(1),
            TrialStep::Before(2),
            TrialStep::Building { before_ms: 28. },
            TrialStep::Built { took_ms: 2_600. },
            TrialStep::After(1),
        ];
        let heard = steps.into_iter().fold(Heard::default(), Heard::with);
        assert_eq!((heard.before, heard.after), (2, 1));
        assert_eq!(heard.before_ms, Some(28.));
        assert_eq!(heard.built_ms, Some(2_600.));
        assert!(!heard.undoing && heard.after_ms.is_none());
        assert!(heard.with(TrialStep::Undoing).undoing);
    }

    #[test]
    fn how_much_faster_is_said_as_people_say_it() {
        assert_eq!(times(70.2), "70 times");
        assert_eq!(times(2.52), "2.5 times");
    }
}
