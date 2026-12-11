//! The results panel's Plan tab: how the database runs a statement, a
//! step a row, the step that costs most marked, and (once asked) the
//! plan before it beside it to compare.

use std::time::{Duration, Instant};

use gpui::{
    Context, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Task, Window,
    div, prelude::*, px, relative, rgb,
};
use sequelizer_engine::plan::{Explain, Plan, PlanKind};

use crate::db::Connection;
use crate::theme::size::{RADIUS_SMALL, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind};
use crate::units;

/// Each nesting level's indent.
const INDENT: f32 = 16.;
/// Deeper steps stop moving right: past this they line up.
const DEEPEST: usize = 12;
/// The time (or cost) column, and the rows column.
const COST_COLUMN: f32 = 150.;
const ROWS_COLUMN: f32 = 150.;
/// A step taking more than this share of the whole is the one to fix.
const HOT: f64 = 0.5;

/// What the plan tab tells the shell.
pub enum PlanEvent {
    /// The statement writes, and the person asked to run it for actual
    /// times: the shell asks them first, then calls [`PlanView::run_confirmed`].
    ConfirmRun,
}

/// A plan that came back, and for what.
struct Shown {
    sql: Box<str>,
    plan: Plan,
    /// How long asking took, end to end.
    took: Duration,
    /// Each step's share of the whole, worked out once.
    shares: Vec<f64>,
    worst: Option<usize>,
}

enum State {
    Empty,
    Asking { how: Explain, _task: Task<()> },
    Ready,
    Failed(SharedString),
}

pub struct PlanView {
    appearance: Appearance,
    state: State,
    /// The latest plan; it stays while another is asked for.
    now: Option<Box<Shown>>,
    /// The plan before it, to compare with.
    before: Option<Box<Shown>>,
    comparing: bool,
    /// For a run the person confirmed after the plan came back.
    connection: Option<Connection>,
}

impl EventEmitter<PlanEvent> for PlanView {}

impl PlanView {
    pub const fn new(appearance: Appearance) -> Self {
        Self {
            appearance,
            state: State::Empty,
            now: None,
            before: None,
            comparing: false,
            connection: None,
        }
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    /// Whether there is a plan, or one was asked for: the panel then has
    /// a Plan tab.
    pub const fn has_anything(&self) -> bool {
        !matches!(self.state, State::Empty)
    }

    /// Whether a plan is being asked for.
    pub const fn is_asking(&self) -> bool {
        matches!(self.state, State::Asking { .. })
    }

    /// Asks for the plan of `sql`. Asked to run it, a statement not yet
    /// planned is planned first: one that writes is run only once the
    /// person confirms ([`PlanEvent::ConfirmRun`]).
    pub fn explain(
        &mut self,
        connection: &Connection,
        sql: &str,
        how: Explain,
        cx: &mut Context<Self>,
    ) {
        // The handle is a queue reference, kept for a confirmed run.
        self.connection = Some(connection.clone());
        let known = self
            .now
            .as_ref()
            .filter(|shown| *shown.sql == *sql)
            .map(|shown| shown.plan.writes);
        match (how, known) {
            (Explain::Run, Some(true)) => cx.emit(PlanEvent::ConfirmRun),
            (Explain::Run, None) => self.ask(sql, Explain::Plan, true, cx),
            (how, _) => self.ask(sql, how, false, cx),
        }
        cx.notify();
    }

    /// The person agreed to run the statement that writes.
    pub fn run_confirmed(&mut self, cx: &mut Context<Self>) {
        // Copied: the plan shown is replaced by the one this asks for.
        let Some(sql) = self.now.as_ref().map(|shown| shown.sql.clone()) else {
            return;
        };
        self.ask(&sql, Explain::Run, false, cx);
    }

    /// Sends the request. `then_run`: once planned, run it too if it
    /// only reads, or ask the person if it writes.
    fn ask(&mut self, sql: &str, how: Explain, then_run: bool, cx: &Context<Self>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let started = Instant::now();
        let asking = connection.explain(sql.into(), how);
        // Kept with the plan, to compare and to run it again.
        let sql: Box<str> = sql.into();
        let task = cx.spawn(async move |this, cx| {
            let answer = asking.await;
            this.update(cx, |view, cx| {
                match answer {
                    Ok(plan) => {
                        let writes = plan.writes;
                        let ran = plan.kind != PlanKind::Estimated;
                        view.show(sql, plan, started.elapsed());
                        if then_run && !ran {
                            if writes {
                                cx.emit(PlanEvent::ConfirmRun);
                            } else if let Some(sql) = view.now.as_ref().map(|s| s.sql.clone()) {
                                // Copied: `view` is borrowed to ask again.
                                view.ask(&sql, Explain::Run, false, cx);
                            }
                        }
                    }
                    Err(error) => view.state = State::Failed(error.to_string().into()),
                }
                cx.notify();
            })
            // The tab closed meanwhile: nobody to show the plan to.
            .ok();
        });
        self.state = State::Asking { how, _task: task };
    }

    /// A plan came back: the one shown before becomes the one to compare
    /// with, unless it is the same statement's estimate, which a run of it
    /// replaces.
    fn show(&mut self, sql: Box<str>, plan: Plan, took: Duration) {
        let superseded = self.now.as_ref().is_some_and(|now| {
            now.sql == sql
                && now.plan.kind == PlanKind::Estimated
                && plan.kind == PlanKind::Analyzed
        });
        let shares = plan.shares();
        let worst = plan.worst();
        let shown = Box::new(Shown {
            sql,
            plan,
            took,
            shares,
            worst,
        });
        let previous = self.now.replace(shown);
        if previous.is_some() && !superseded {
            self.before = previous;
            // `SEQUELIZER_DEV_PLAN_COMPARE=1`: compare as soon as there are two.
            self.comparing |= std::env::var_os("SEQUELIZER_DEV_PLAN_COMPARE").is_some();
        }
        self.state = State::Ready;
    }

    fn toggle_compare(&mut self, cx: &mut Context<Self>) {
        self.comparing = !self.comparing && self.before.is_some();
        cx.notify();
    }
}

impl Render for PlanView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let base = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text));
        let Some(now) = &self.now else {
            return base.child(match &self.state {
                State::Asking { how, .. } => message(asking_words(*how), None, palette),
                State::Failed(error) => message("No plan", Some(error.clone()), palette),
                State::Empty | State::Ready => message(
                    "No plan yet",
                    Some("Press ⌘E in the editor to plan the statement at the cursor, ⌘⇧E to run it for actual times.".into()),
                    palette,
                ),
            });
        };
        let comparing = self.comparing && self.before.is_some();
        let status = match &self.state {
            State::Asking { how, .. } => Some((SharedString::from(asking_words(*how)), false)),
            State::Failed(error) => Some((error.clone(), true)),
            State::Empty | State::Ready => None,
        };
        base.child(self.facts(now, palette, cx))
            .children(status.map(|(text, failed)| {
                div()
                    .px(px(S4))
                    .py(px(S1))
                    .small()
                    .border_b_1()
                    .border_color(rgb(palette.line))
                    .text_color(rgb(if failed {
                        palette.danger
                    } else {
                        palette.muted
                    }))
                    .child(text)
            }))
            .child(match (comparing, &self.before) {
                (true, Some(before)) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(rgb(palette.line))
                            .child(side_head("Before", before, palette))
                            .child(steps("before", before, palette)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(side_head("Now", now, palette))
                            .child(steps("now", now, palette)),
                    ),
                _ => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(steps("plan", now, palette)),
            })
            .child(
                div()
                    .flex_none()
                    .px(px(S4))
                    .py(px(S1))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(source(&now.plan)),
            )
    }
}

impl PlanView {
    /// The row of facts over the steps, and the buttons beside them.
    fn facts(&self, now: &Shown, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let plan = &now.plan;
        let asking = self.is_asking();
        let facts: Vec<(&'static str, String, String, Option<u32>)> =
            match (self.comparing, self.before.as_ref()) {
                (true, Some(before)) => compare_facts(&before.plan, plan, palette),
                _ => plan_facts(now, palette),
            };
        div()
            .flex_none()
            .flex()
            .items_start()
            .gap(px(S6))
            .px(px(S4))
            .py(px(S3))
            .border_b_1()
            .border_color(rgb(palette.line))
            .children(facts.into_iter().map(|(key, value, detail, ink)| {
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .caption()
                            .semibold()
                            .text_color(rgb(palette.muted))
                            .child(key.to_uppercase()),
                    )
                    .child(
                        div()
                            .title()
                            .semibold()
                            .tabular()
                            .text_color(rgb(ink.unwrap_or(palette.work_text)))
                            .child(value),
                    )
                    .child(
                        div()
                            .small()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child(detail),
                    )
            }))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(S2))
                    .when(plan.kind == PlanKind::Estimated, |d| {
                        d.child(
                            Button::new("plan-run", "Run for actual times")
                                .keys("⌘⇧E")
                                .small()
                                .disabled(asking)
                                .render(palette)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    let Some(connection) = view.connection.clone() else {
                                        return;
                                    };
                                    // Copied: `view` is borrowed to ask.
                                    let Some(sql) = view.now.as_ref().map(|s| s.sql.clone()) else {
                                        return;
                                    };
                                    view.explain(&connection, &sql, Explain::Run, cx);
                                })),
                        )
                    })
                    .when(self.before.is_some(), |d| {
                        d.child(
                            Button::new(
                                "plan-compare",
                                if self.comparing {
                                    "Show one plan"
                                } else {
                                    "Compare with before"
                                },
                            )
                            .kind(Kind::Quiet)
                            .small()
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.toggle_compare(cx))),
                        )
                    }),
            )
    }
}

/// The plan's facts: key, value, what it means, and a colour for one
/// worth worrying about.
fn plan_facts(
    shown: &Shown,
    palette: &Palette,
) -> Vec<(&'static str, String, String, Option<u32>)> {
    let (plan, took) = (&shown.plan, shown.took);
    let hot = shown
        .worst
        .and_then(|at| Some((at, *shown.shares.get(at)?)));
    let hot_fact = hot.and_then(|(at, share)| {
        let step = plan.steps.get(at)?;
        Some((
            "Hot step",
            percent(share),
            step_name(step.operation.as_ref(), step.target.as_deref()),
            (share > HOT).then_some(palette.danger),
        ))
    });
    let mut facts = match plan.kind {
        PlanKind::Analyzed => vec![(
            "Time",
            plan.execution_ms.map_or_else(|| "—".to_owned(), ms),
            plan.planning_ms.map_or_else(
                || "ran once, rolled back".to_owned(),
                |planning| format!("ran once, rolled back · planning {}", ms(planning)),
            ),
            None,
        )],
        PlanKind::Estimated => vec![(
            "Estimate",
            cost(plan.steps.first().map_or(0.0, |s| s.cost)),
            format!("planner's cost · nothing run · {}", units::duration(took)),
            None,
        )],
        PlanKind::Generic => vec![(
            "Generic plan",
            cost(plan.steps.first().map_or(0.0, |s| s.cost)),
            "for any values of its parameters · nothing run".to_owned(),
            None,
        )],
    };
    facts.extend(hot_fact);
    match plan.read_and_kept() {
        Some((read, kept)) => facts.push((
            "Rows read / kept",
            format!(
                "{} / {}",
                units::compact(whole(read)),
                units::compact(whole(kept))
            ),
            if kept >= 1.0 && read / kept >= 10.0 {
                format!("{} read per row kept", units::compact(whole(read / kept)))
            } else {
                "read by its scans, returned".to_owned()
            },
            None,
        )),
        None => facts.push((
            "Rows expected",
            units::compact(whole(plan.steps.first().map_or(0.0, |s| s.estimated_rows))),
            "the planner's estimate".to_owned(),
            None,
        )),
    }
    if let Some(pages) = plan.buffers() {
        facts.push((
            "Pages",
            units::compact(pages.hit.saturating_add(pages.read)),
            format!(
                "{} in memory · {} read",
                units::grouped(pages.hit),
                units::grouped(pages.read)
            ),
            None,
        ));
    }
    if plan.writes && plan.kind == PlanKind::Analyzed {
        facts.push((
            "Writes",
            "rolled back".to_owned(),
            "it changed rows to measure, then undid them".to_owned(),
            Some(palette.warning),
        ));
    }
    facts
}

/// Two plans' facts side by side: the time (or cost) now against before.
fn compare_facts(
    before: &Plan,
    now: &Plan,
    palette: &Palette,
) -> Vec<(&'static str, String, String, Option<u32>)> {
    let measure = |plan: &Plan| match plan.kind {
        PlanKind::Analyzed => plan.execution_ms.map(|t| (t, true)),
        PlanKind::Estimated | PlanKind::Generic => plan.steps.first().map(|s| (s.cost, false)),
    };
    let say = |(value, timed): (f64, bool)| if timed { ms(value) } else { cost(value) };
    let (Some(was), Some(is)) = (measure(before), measure(now)) else {
        return Vec::new();
    };
    let mut facts = vec![
        ("Now", say(is), kind_words(now.kind).to_owned(), None),
        ("Before", say(was), kind_words(before.kind).to_owned(), None),
    ];
    // Times compare with times and costs with costs; not one with the other.
    if was.1 == is.1 && was.0 > 0.0 && is.0 > 0.0 {
        let (factor, better) = if is.0 <= was.0 {
            (was.0 / is.0, true)
        } else {
            (is.0 / was.0, false)
        };
        facts.push((
            "Change",
            format!("{factor:.1}×"),
            if better { "faster" } else { "slower" }.to_owned(),
            Some(if better { palette.ok } else { palette.danger }),
        ));
    }
    facts
}

/// A plan side's heading while comparing.
fn side_head(name: &'static str, shown: &Shown, palette: &Palette) -> impl IntoElement {
    div()
        .flex_none()
        .flex()
        .gap(px(S2))
        .px(px(S3))
        .py(px(S1))
        .border_b_1()
        .border_color(rgb(palette.line))
        .child(div().small().semibold().child(name))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .small()
                .mono()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(one_line(&shown.sql)),
        )
}

/// The steps, a row each, under a header.
fn steps(id: &'static str, shown: &Shown, palette: &Palette) -> impl IntoElement {
    let ran = shown.plan.kind == PlanKind::Analyzed;
    let head = div()
        .flex_none()
        .flex()
        .px(px(S3))
        .py(px(S1))
        .caption()
        .text_color(rgb(palette.muted))
        .border_b_1()
        .border_color(rgb(palette.line))
        .child(div().flex_1().child("Step"))
        .child(
            div()
                .w(px(COST_COLUMN))
                .child(if ran { "Time (own)" } else { "Cost (own)" }),
        )
        .child(div().w(px(ROWS_COLUMN)).text_right().child(if ran {
            "Rows"
        } else {
            "Rows (est.)"
        }));
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(head)
        .child(
            div()
                .id(id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(
                    (0..shown.plan.steps.len()).filter_map(|at| step_row(shown, at, palette)),
                ),
        )
}

/// Step `at`: what it does and on what, its details, its own time (or
/// cost) with a bar for its share, and its rows.
fn step_row(shown: &Shown, at: usize, palette: &Palette) -> Option<gpui::Div> {
    let plan = &shown.plan;
    let step = plan.steps.get(at)?;
    let ran = plan.kind == PlanKind::Analyzed;
    let share = shown.shares.get(at).copied().unwrap_or(0.0);
    let hot = shown.worst == Some(at) && share > HOT;
    let own = if ran {
        plan.self_ms(at).map_or_else(|| "—".to_owned(), ms)
    } else {
        cost(plan.self_cost(at))
    };
    let actual = step.actual.filter(|a| a.loops > 0.0);
    let rows = match (ran, actual) {
        (true, Some(actual)) => units::grouped(whole(actual.all_rows())),
        (true, None) => "never ran".to_owned(),
        (false, _) => units::compact(whole(step.estimated_rows)),
    };
    let estimate = actual.filter(|_| plan.misjudged(at)).map(|actual| {
        let loops = if actual.loops > 1.0 {
            format!(" · {} loops", units::grouped(whole(actual.loops)))
        } else {
            String::new()
        };
        format!(
            "est. {}{loops}",
            units::compact(whole(step.estimated_rows * actual.loops.max(1.0)))
        )
    });
    let depth = step.depth.min(DEEPEST);
    let what = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .pr(px(S3))
        .pl(px(INDENT * units::px_of(depth)))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .gap(px(S1 + 2.))
                .small()
                .min_w_0()
                // Elements own their text: a step's words are copied to draw.
                .child(
                    div()
                        .flex_none()
                        .semibold()
                        .child(step.operation.to_string()),
                )
                .children(step.target.as_deref().map(|target| {
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(target.to_owned())
                })),
        )
        .when(!step.details.is_empty(), |d| {
            d.child(
                div()
                    .caption()
                    .mono()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(step.details.join(" · ")),
            )
        });
    let time = time_cell(own, share, hot, palette);
    let count = div()
        .w(px(ROWS_COLUMN))
        .flex_none()
        .flex()
        .flex_col()
        .items_end()
        .child(div().small().mono().tabular().child(rows))
        .children(estimate.map(|words| {
            div()
                .caption()
                .tabular()
                .text_color(rgb(palette.warning))
                .child(words)
        }));
    Some(
        div()
            .flex()
            .items_center()
            .px(px(S3))
            .py(px(S1 + 2.))
            .border_b_1()
            .border_color(rgb(palette.line))
            .when(hot, |d| d.bg(rgb(palette.removed)))
            .child(what)
            .child(time)
            .child(count),
    )
}

/// A step's own time (or cost), with a bar for its share of the whole.
fn time_cell(own: String, share: f64, hot: bool, palette: &Palette) -> gpui::Div {
    div()
        .w(px(COST_COLUMN))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(2.))
        .pr(px(S3))
        .child(div().small().mono().tabular().child(own))
        .child(
            div()
                .w_full()
                .h(px(5.))
                .rounded(px(RADIUS_SMALL))
                .bg(rgb(palette.line))
                .child(
                    div()
                        .h_full()
                        .rounded(px(RADIUS_SMALL))
                        .w(relative(bar(share)))
                        .bg(rgb(if hot { palette.danger } else { palette.accent })),
                ),
        )
}

/// Where the numbers came from, under the steps.
const fn source(plan: &Plan) -> &'static str {
    match plan.kind {
        PlanKind::Analyzed => {
            "Ran once inside a transaction that was rolled back · a step's own time leaves out the steps under it · rows over all its loops"
        }
        PlanKind::Estimated => {
            "Planned, not run: costs are the planner's units, rows its estimates · ⌘⇧E runs it for actual times"
        }
        PlanKind::Generic => {
            "Planned for any values of its parameters, not run: costs are the planner's units"
        }
    }
}

const fn kind_words(kind: PlanKind) -> &'static str {
    match kind {
        PlanKind::Analyzed => "actual time",
        PlanKind::Estimated => "planner's cost",
        PlanKind::Generic => "planner's cost, generic",
    }
}

const fn asking_words(how: Explain) -> &'static str {
    match how {
        Explain::Plan => "Planning…",
        Explain::Run => "Running it to measure, then rolling back…",
    }
}

/// A centred message, for no plan yet.
fn message(
    title: &'static str,
    detail: Option<SharedString>,
    palette: &Palette,
) -> impl IntoElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(S1))
        .px(px(S6))
        .child(div().body().semibold().child(title))
        .children(detail.map(|detail| {
            div()
                .small()
                .text_center()
                .text_color(rgb(palette.muted))
                .child(detail)
        }))
}

fn step_name(operation: &str, target: Option<&str>) -> String {
    match target {
        Some(target) => format!("{operation} {target}"),
        None => operation.to_owned(),
    }
}

/// The statement on one line, for a heading.
fn one_line(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A bar's length for a share: never quite nothing, so a step that took
/// a little shows it did.
fn bar(share: f64) -> f32 {
    let share = if share > 0.0 {
        share.clamp(0.01, 1.0)
    } else {
        0.0
    };
    // Two decimals are all a bar's length shows.
    format!("{share:.2}").parse().unwrap_or(0.0)
}

fn percent(share: f64) -> String {
    let p = share * 100.0;
    if p < 10.0 {
        format!("{p:.1} %")
    } else {
        format!("{p:.0} %")
    }
}

/// Milliseconds as a person reads them: "0.08 ms", "198.9 ms",
/// "2,641 ms", "12.3 s".
fn ms(value: f64) -> String {
    match value {
        v if v < 1.0 => format!("{v:.2} ms"),
        v if v < 1_000.0 => format!("{v:.1} ms"),
        v if v < 10_000.0 => format!("{} ms", units::grouped(whole(v))),
        v => format!("{:.1} s", v / 1_000.0),
    }
}

fn cost(value: f64) -> String {
    if value < 100.0 {
        format!("{value:.2}")
    } else {
        units::grouped(whole(value))
    }
}

/// A count the database sent as a number, as a whole one: rounded, and
/// never below 0.
pub(super) fn whole(value: f64) -> u64 {
    if value.is_finite() && value > 0.0 {
        // Past u64's range it saturates.
        format!("{value:.0}").parse().unwrap_or(u64::MAX)
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::{bar, cost, ms, one_line, whole};

    #[test]
    fn times_read_at_their_scale() {
        assert_eq!(ms(0.08), "0.08 ms");
        assert_eq!(ms(198.94), "198.9 ms");
        assert_eq!(ms(2641.1), "2,641 ms");
        assert_eq!(ms(12_345.0), "12.3 s");
    }

    #[test]
    fn counts_from_the_server_never_panic() {
        assert_eq!(whole(131_022_410.0), 131_022_410);
        assert_eq!(whole(2.6), 3);
        assert_eq!(whole(-1.0), 0);
        assert_eq!(whole(f64::NAN), 0);
        assert_eq!(whole(f64::INFINITY), 0);
        assert_eq!(whole(1e30), u64::MAX);
        assert_eq!(cost(2_295_224.3), "2,295,224");
        assert_eq!(cost(0.5), "0.50");
    }

    #[test]
    fn a_bar_shows_any_share_at_all() {
        assert!(bar(0.0).abs() < f32::EPSILON);
        assert!((bar(0.0001) - 0.01).abs() < f32::EPSILON);
        assert!((bar(2.0) - 1.0).abs() < f32::EPSILON);
        assert_eq!(one_line("SELECT *\n  FROM t"), "SELECT * FROM t");
    }
}
