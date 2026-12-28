//! How the database runs a statement: where the time goes in a sentence,
//! then a step a row in plain words, the heaviest one's bar solid; the
//! server's own text is a press away, and so is the plan before it, side
//! by side.

use gpui::{
    ClipboardItem, Context, EventEmitter, Hsla, IntoElement, ParentElement, Render, SharedString,
    Styled, Task, Window, div, prelude::*, px, relative, rgb,
};
use sequelizer_engine::plan::{Explain, Plan, PlanKind};

use crate::assets::Icon;
use crate::db::Connection;
use crate::theme::size::{RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, S6, TIGHT};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, segmented};
use crate::units;

/// Each nesting level's indent.
const INDENT: f32 = 24.;
/// Deeper steps stop moving right: past this they line up.
const DEEPEST: usize = 10;
/// A step's bar, and while two plans are side by side.
const BAR: f32 = 200.;
const BAR_NARROW: f32 = 72.;
const BAR_HEIGHT: f32 = 8.;
/// The heaviest step's bar is solid; the others' are this much of it.
const LIGHTER: f32 = 0.35;
/// A step's own time or share.
const OWN: f32 = 64.;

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
    state: State,
    /// The latest plan; it stays while another is asked for.
    now: Option<Box<Shown>>,
    /// The plan before it, to compare with.
    before: Option<Box<Shown>>,
    comparing: bool,
    /// In the server's own words rather than the steps in plain ones.
    as_text: bool,
    /// For a run the person confirmed after the plan came back.
    connection: Option<Connection>,
}

impl EventEmitter<PlanEvent> for PlanView {}

impl PlanView {
    pub const fn new() -> Self {
        Self {
            state: State::Empty,
            now: None,
            before: None,
            comparing: false,
            as_text: false,
            connection: None,
        }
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
                        view.show(sql, plan);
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
    fn show(&mut self, sql: Box<str>, plan: Plan) {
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
            shares,
            worst,
        });
        let previous = self.now.replace(shown);
        if previous.is_some() && !superseded {
            self.before = previous;
            // `SEQUELIZER_DEV_PLAN_COMPARE=1`: compare as soon as there are two.
            self.comparing |= crate::switches::var_os("SEQUELIZER_DEV_PLAN_COMPARE").is_some();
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
        let palette = theme::palette(cx);
        let base = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text));
        let Some(now) = &self.now else {
            return base.child(match &self.state {
                State::Asking { how, .. } => message(asking_words(*how), None, palette),
                // A shared string: a cheap reference.
                State::Failed(error) => message("No plan", Some(error.clone()), palette),
                State::Empty | State::Ready => message(
                    "No plan yet",
                    Some("⌘E plans the statement at the cursor, ⌘⇧E runs it to time it.".into()),
                    palette,
                ),
            });
        };
        let before = self.before.as_ref().filter(|_| self.comparing);
        let body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .gap(px(S3))
            .px(px(S4))
            .pb(px(S4));
        base.child(self.head(now, before.map(|b| &**b), palette, cx))
            .child(match before {
                Some(before) => body
                    .child(self.side("plan-before", Some("Before"), before, palette))
                    .child(self.side("plan-now", Some("Now"), now, palette)),
                None => body.child(self.side("plan-steps", None, now, palette)),
            })
    }
}

impl PlanView {
    /// Where the time goes, in a sentence, and how it is known; the steps
    /// or the server's own text beside it.
    fn head(
        &self,
        now: &Shown,
        before: Option<&Shown>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let compared = before.and_then(|before| compared(&before.plan, &now.plan));
        let (title, detail) = compared.unwrap_or_else(|| (now.plan.headline(), found(&now.plan)));
        // The same line says what is being asked for, so nothing moves.
        let (detail, ink) = match &self.state {
            State::Asking { how, .. } => (asking_words(*how).into(), palette.muted),
            // A shared string: a cheap reference.
            State::Failed(error) => (error.clone(), palette.danger),
            State::Empty | State::Ready => (SharedString::from(detail), palette.muted),
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S4))
            .py(px(S3))
            .child(
                div()
                    .debug_selector(|| "plan-says".to_owned())
                    .flex_1()
                    .min_w_0()
                    .child(div().title().truncate().child(title))
                    .child(
                        div()
                            .small()
                            .tabular()
                            .truncate()
                            .text_color(rgb(ink))
                            .child(detail),
                    ),
            )
            .when(self.before.is_some(), |d| {
                let words = if self.comparing {
                    "Show one plan"
                } else {
                    "Compare with before"
                };
                d.child(
                    Button::new("plan-compare", words)
                        .kind(Kind::Quiet)
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_compare(cx))),
                )
            })
            .child(segmented(
                palette,
                "plan-as",
                [(false, "Steps", None), (true, "Text", None)],
                self.as_text,
                cx,
                |view, as_text, _, cx| {
                    view.as_text = as_text;
                    cx.notify();
                },
            ))
            .when(self.as_text, |d| {
                d.child(
                    Button::new("plan-copy", "Copy")
                        .kind(Kind::Quiet)
                        .icon(Icon::Copy)
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(now) = &view.now {
                                cx.write_to_clipboard(ClipboardItem::new_string(as_text(
                                    &now.plan,
                                )));
                            }
                        })),
                )
            })
            .when(now.plan.kind == PlanKind::Estimated, |d| {
                d.child(
                    Button::new("plan-run", "Time it")
                        .kind(Kind::Secondary)
                        .keys("⌘⇧E")
                        .disabled(self.is_asking())
                        .render(palette)
                        .debug_selector(|| "plan-run".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.time_it(cx))),
                )
            })
    }

    /// Runs the statement planned, for its actual times.
    fn time_it(&mut self, cx: &mut Context<Self>) {
        // Both copied: `self` is borrowed to ask.
        let connection = self.connection.clone();
        let sql = self.now.as_ref().map(|shown| shown.sql.clone());
        if let (Some(connection), Some(sql)) = (connection, sql) {
            self.explain(&connection, &sql, Explain::Run, cx);
        }
    }

    /// One plan, with its name and statement over it while two are shown.
    fn side(
        &self,
        id: &'static str,
        name: Option<&'static str>,
        shown: &Shown,
        palette: &Palette,
    ) -> impl IntoElement {
        let card = div()
            .id(id)
            .flex_initial()
            .min_h_0()
            .overflow_y_scroll()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.line));
        let card = if self.as_text {
            card.p(px(S3)).small().mono().children(
                as_text(&shown.plan)
                    .lines()
                    // Elements own their text.
                    .map(|line| div().whitespace_nowrap().child(line.to_owned())),
            )
        } else {
            let steps = shown.plan.steps.len();
            let narrow = name.is_some();
            card.children((0..steps).filter_map(|at| step_row(shown, at, narrow, palette)))
        };
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .children(name.map(|name| side_head(name, shown, palette)))
            .child(card)
    }
}

/// Whether a step took longer than the whole did: cores worked at the same
/// time, and its time is all of theirs.
fn side_by_side(plan: &Plan) -> bool {
    plan.execution_ms.is_some_and(|whole| {
        (0..plan.steps.len())
            .filter_map(|at| plan.self_ms(at))
            .any(|own| own > whole)
    })
}

/// How what the plan says is known, and the figures worth knowing first.
fn found(plan: &Plan) -> String {
    let undone = if plan.writes {
        " What it changed was undone."
    } else {
        ""
    };
    match plan.kind {
        // Only the whole of it is known.
        PlanKind::Analyzed if !plan.is_weighed() => {
            let took = plan.execution_ms.map_or_else(|| "—".to_owned(), ms);
            let top = plan.steps.first().and_then(|top| top.actual);
            let rows = top.and_then(|top| top.all_rows()).map_or(0, whole);
            let done = if plan.writes { "changed" } else { "found" };
            let rows = units::count(rows, "row", "rows");
            format!("Timed as a whole: {took}, {rows} {done}.{undone}")
        }
        PlanKind::Estimated if !plan.is_weighed() => {
            "Planned, not run. The database doesn’t say what each step costs.".to_owned()
        }
        PlanKind::Analyzed => {
            let took = plan.execution_ms.map_or_else(|| "—".to_owned(), ms);
            let read = plan.read_and_kept().map_or_else(String::new, |(read, _)| {
                format!(", {} read", units::count(whole(read), "row", "rows"))
            });
            let cores = if side_by_side(plan) {
                " Each step adds up the work of every core."
            } else {
                ""
            };
            format!("Timed: {took}{read}.{cores}{undone}")
        }
        PlanKind::Estimated => {
            let rows = plan.reach().map_or(0.0, |(rows, _)| rows);
            format!(
                "Planned, not run. About {} expected.",
                units::count(whole(rows), "row", "rows")
            )
        }
        PlanKind::Generic => "Planned for any values of its parameters, not run.".to_owned(),
    }
}

/// The plan now against the one before, and the two figures. Times
/// compare with times and costs with costs, not one with the other.
fn compared(before: &Plan, now: &Plan) -> Option<(String, String)> {
    let measure = |plan: &Plan| match plan.kind {
        PlanKind::Analyzed => plan.execution_ms.map(|t| (t, true)),
        PlanKind::Estimated | PlanKind::Generic => plan.reach().map(|(_, cost)| (cost, false)),
    };
    let ((was, was_timed), (is, timed)) = (measure(before)?, measure(now)?);
    let say = |value: f64, timed: bool| {
        if timed {
            ms(value)
        } else {
            format!("a cost of {}", cost(value))
        }
    };
    let figures = format!("{} now, {} before.", say(is, timed), say(was, was_timed));
    if was_timed != timed || was <= 0.0 || is <= 0.0 {
        let title = "One was timed and the other only planned".to_owned();
        return Some((title, figures));
    }
    let (factor, better) = if is <= was {
        (was / is, true)
    } else {
        (is / was, false)
    };
    let title = match (better, timed) {
        _ if factor < 1.05 => "About the same as before".to_owned(),
        (true, true) => format!("{factor:.1}× faster than before"),
        (false, true) => format!("{factor:.1}× slower than before"),
        (true, false) => format!("Planned at {factor:.1}× less than before"),
        (false, false) => format!("Planned at {factor:.1}× more than before"),
    };
    Some((title, figures))
}

/// A plan side's heading while comparing.
fn side_head(name: &'static str, shown: &Shown, palette: &Palette) -> impl IntoElement {
    div()
        .flex_none()
        .flex()
        .gap(px(S2))
        .pb(px(TIGHT))
        .small()
        .child(div().medium().child(name))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .mono()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(one_line(&shown.sql)),
        )
}

/// Step `at` in plain words: what it does over how, a bar for its share
/// of the whole, and its own time (or, planned, that share).
fn step_row(shown: &Shown, at: usize, narrow: bool, palette: &Palette) -> Option<gpui::Div> {
    let plan = &shown.plan;
    let step = plan.steps.get(at)?;
    let ran = plan.kind == PlanKind::Analyzed;
    let weighed = plan.is_weighed();
    let share = shown.shares.get(at).copied().unwrap_or(0.0);
    let own = if ran {
        plan.self_ms(at).map_or_else(|| "—".to_owned(), ms)
    } else {
        // The planner's units mean nothing by themselves; a share does.
        format!("{:.0}%", share * 100.0)
    };
    let actual = step.actual.filter(|a| a.loops > 0.0);
    let rows = match (ran, actual) {
        (true, Some(actual)) => actual
            .all_rows()
            .map(|rows| units::count(whole(rows), "row", "rows")),
        (true, None) if step.actual.is_some() => Some("never ran".to_owned()),
        // The engine says nothing of it.
        (true, None) => None,
        (false, _) => Some(format!(
            "about {}",
            units::count(whole(step.estimated_rows), "row", "rows")
        )),
    };
    let how = match step.plain.how.as_deref() {
        how if !weighed => how.unwrap_or_default().to_owned(),
        how => {
            // Drawn text owns its words.
            let said: Vec<String> = how.map(str::to_owned).into_iter().chain(rows).collect();
            said.join(", ")
        }
    };
    // Rows the planner got badly wrong are why most bad plans are chosen.
    let expected = actual.filter(|_| plan.misjudged(at)).map(|actual| {
        let expected = whole(step.estimated_rows * actual.loops);
        format!("{} expected", units::grouped(expected))
    });
    let heaviest = shown.worst == Some(at);
    let bar_ink = Hsla::from(rgb(palette.accent)).opacity(if heaviest { 1.0 } else { LIGHTER });
    let words = div()
        .flex_1()
        .min_w_0()
        .pl(px(INDENT * units::px_of(step.depth.min(DEEPEST))))
        // Elements own their text: a step's words are copied to draw.
        .child(div().medium().truncate().child(step.plain.does.to_string()))
        .when(!how.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .gap(px(S2))
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(div().min_w_0().truncate().child(how))
                    .children(expected.map(|words| {
                        div()
                            .flex_none()
                            .text_color(rgb(palette.warning))
                            .child(words)
                    })),
            )
        });
    let bar = div()
        .w(px(if narrow { BAR_NARROW } else { BAR }))
        .flex_none()
        .h(px(BAR_HEIGHT))
        .rounded(px(RADIUS_SMALL))
        .bg(rgb(palette.line))
        .child(
            div()
                .h_full()
                .rounded(px(RADIUS_SMALL))
                .w(relative(bar(share)))
                .bg(bar_ink),
        );
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(S4))
            .px(px(S4))
            .py(px(S2))
            .when(at > 0, |d| d.border_t_1().border_color(rgb(palette.line)))
            .child(words)
            .when(weighed, |d| {
                d.child(bar).child(
                    div()
                        .w(px(OWN))
                        .flex_none()
                        .text_right()
                        .tabular()
                        .child(own),
                )
            }),
    )
}

/// The plan in the server's own words, laid out as it lays out its text,
/// with every figure there is.
fn as_text(plan: &Plan) -> String {
    let weighed = plan.is_weighed();
    let mut lines = Vec::with_capacity(plan.steps.len() * 2);
    for step in &plan.steps {
        let pad = " ".repeat(step.depth * 6);
        let (arrow, under) = if step.depth == 0 {
            (String::new(), "  ".to_owned())
        } else {
            (
                format!("{}->  ", " ".repeat(step.depth * 6 - 4)),
                format!("{pad}  "),
            )
        };
        let actual = step.actual.map_or_else(String::new, |actual| {
            if actual.loops > 0.0 {
                let rows = actual
                    .rows
                    .map_or_else(String::new, |rows| format!(" rows={rows}"));
                format!(
                    " (time={:.3}{rows} loops={})",
                    actual.total_ms, actual.loops
                )
            } else {
                " (never executed)".to_owned()
            }
        });
        let expected = if weighed {
            format!("  (cost={:.2} rows={})", step.cost, step.estimated_rows)
        } else {
            String::new()
        };
        let name = step_name(&step.operation, step.target.as_deref());
        lines.push(format!("{arrow}{name}{expected}{actual}"));
        lines.extend(step.details.iter().map(|detail| format!("{under}{detail}")));
    }
    lines.extend(
        plan.buffers()
            .map(|pages| format!("Pages: {} in memory, {} read", pages.hit, pages.read)),
    );
    lines.extend(
        plan.planning_ms
            .map(|t| format!("Planning Time: {t:.3} ms")),
    );
    lines.extend(
        plan.execution_ms
            .map(|t| format!("Execution Time: {t:.3} ms")),
    );
    lines.join("\n")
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
    use super::{bar, cost, ms, one_line, side_by_side, whole};
    use sequelizer_engine::plan::{Actual, Plain, Plan, PlanKind, Step};

    /// 842 ms of reading in a query of 54 is many cores' worth.
    #[test]
    fn a_step_longer_than_its_query_was_several_cores() {
        let one = |own: f64| Plan {
            kind: PlanKind::Analyzed,
            steps: vec![Step {
                depth: 0,
                plain: Plain {
                    does: "Read orders".into(),
                    doing: "reading orders".into(),
                    how: None,
                },
                operation: "DUCKLAKE_SCAN".into(),
                target: None,
                details: Vec::new(),
                cost: 0.0,
                estimated_rows: 1.0,
                actual: Some(Actual {
                    rows: Some(1.0),
                    loops: 1.0,
                    total_ms: own,
                    processes: 1.0,
                }),
                buffers: None,
            }],
            planning_ms: None,
            execution_ms: Some(54.2),
            writes: false,
        };
        assert!(side_by_side(&one(842.4)));
        assert!(!side_by_side(&one(50.1)));
    }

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
