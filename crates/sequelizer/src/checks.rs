//! The connection Test, from the design's `ConnTest` board and its
//! `V_Test*` states: every step of connecting in order, each with what it
//! found and how long it took, stopping at the first that fails and saying
//! why; then what the login can see.
//!
//! Steps arrive one at a time from the IO thread as they finish, so a slow
//! step shows where the time goes while it is being spent.

use std::time::Duration;

use gpui::{
    AnyElement, ClipboardItem, Context, Div, EventEmitter, HighlightStyle, IntoElement,
    ParentElement, Render, SharedString, Styled, StyledText, Task, Window, div, prelude::*, px,
    rgb,
};
use sequelizer_engine::{Checked, ConnectProblem, Engine, Level, Protection, Step};
use sequelizer_pg::Tested;

use crate::assets::Icon;
use crate::connections::{card, explain, note_text};
use crate::db::{self, Credentials, Target};
use crate::io::Io;
use crate::theme::size::{ICON, RADIUS, S1, S2, S3, S6};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, icon};
use crate::units;
use crate::windows;

/// What the screen asks of the window holding it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestEvent {
    /// Back to the form, as it was.
    Back,
    /// Save the form and open the connection in its own window.
    SaveAndOpen,
    /// Trust this host key for the bastion at `host:port`, then test again.
    Trust {
        host: Box<str>,
        port: u16,
        fingerprint: Box<str>,
    },
    /// Test again as it is.
    Retry,
}

/// What is being tested, as the form had it.
#[derive(Debug)]
pub struct TestRequest {
    pub target: Target,
    pub credentials: Credentials,
    pub engine: Engine,
    pub protection: Protection,
    /// Editing a saved connection rather than making one.
    pub editing: bool,
}

/// How the test ended, once it has.
enum Outcome {
    Passed(Tested),
    Failed {
        problem: ConnectProblem,
        message: Box<str>,
        /// The bastion's key, when it is one Sequelizer hasn't met.
        fingerprint: Option<Box<str>>,
    },
}

pub struct TestScreen {
    appearance: Appearance,
    engine: Engine,
    protection: Protection,
    editing: bool,
    /// The steps this connection takes, in order: the SSH step only
    /// through a bastion.
    expected: Vec<Step>,
    /// Who connects where, how: `user @ host:port/database · TLS mode`,
    /// and the bastion when there is one.
    summary: SharedString,
    /// The words a DBA needs, for Copy for a DBA.
    who: SharedString,
    /// The bastion's address, for trusting its key.
    bastion: Option<(Box<str>, u16)>,
    steps: Vec<Checked>,
    outcome: Option<Outcome>,
    /// Drawn in place, in Home's one box: the steps and what to do.
    compact: bool,
    _task: Task<()>,
}

impl EventEmitter<TestEvent> for TestScreen {}

impl std::fmt::Debug for TestScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestScreen")
            .field("steps", &self.steps.len())
            .finish_non_exhaustive()
    }
}

impl TestScreen {
    /// Starts testing at once.
    pub fn start(request: TestRequest, appearance: Appearance, cx: &Context<Self>) -> Self {
        let TestRequest {
            target,
            credentials,
            engine,
            protection,
            editing,
        } = request;
        let expected = Step::ALL
            .into_iter()
            .filter(|step| *step != Step::Ssh || target.route.is_some())
            .collect();
        let tls = match target.tls {
            sequelizer_pg::Tls::Off => "off",
            sequelizer_pg::Tls::Require => "require",
            sequelizer_pg::Tls::VerifyFull => "verify-full",
        };
        let route = target
            .route
            .as_ref()
            .map_or_default(|route| format!(" · through SSH {}", route.host));
        let summary = format!(
            "{} @ {}:{}/{} · TLS {tls}{route}",
            target.user, target.host, target.port, target.database
        );
        let who = format!(
            "user {}, database {}, server {}:{}{route}",
            target.user, target.database, target.host, target.port
        );
        // Copied: the target goes to the IO thread.
        let bastion = target.route.as_ref().map(|r| (r.host.clone(), r.port));
        let ready = windows::prepared(target, cx);
        let task = cx.spawn(async move |screen, cx| {
            let target = ready.await;
            let (mut steps, testing) =
                cx.update(|cx| db::test(cx.global::<Io>(), target, credentials));
            while let Some(step) = steps.recv().await {
                let shown = screen.update(cx, |screen, cx| {
                    screen.steps.push(step);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
            let outcome = match testing.await {
                Ok(tested) => Outcome::Passed(tested),
                Err(error) => Outcome::Failed {
                    problem: error.connect_problem(),
                    message: error.to_string().into(),
                    fingerprint: error.unknown_host_key().map(Box::from),
                },
            };
            screen
                .update(cx, |screen, cx| {
                    screen.outcome = Some(outcome);
                    cx.notify();
                })
                .ok();
        });
        Self {
            appearance,
            engine,
            protection,
            editing,
            expected,
            summary: summary.into(),
            who: who.into(),
            bastion,
            steps: Vec::new(),
            outcome: None,
            compact: false,
            _task: task,
        }
    }

    /// Drawn in place (Home's one box) rather than as a screen.
    #[must_use]
    pub const fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// In place: the headline and how far it got, each step, and what to
    /// try. Its one button is Trust, for a bastion not known yet (the box
    /// and the sheet have Retry and the rest).
    fn in_place(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let failed = matches!(self.outcome, Some(Outcome::Failed { .. }));
        let advice = match &self.outcome {
            Some(Outcome::Failed { problem, .. }) => Some(explain(*problem).1),
            _ => None,
        };
        let stopped = self.outcome.is_some();
        let rows = self.expected.iter().enumerate().map(|(index, step)| {
            let taken = self.steps.iter().find(|c| c.step == *step);
            let running = !stopped && index == self.steps.len();
            self.step_row(*step, taken, running, palette)
        });
        div()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(if failed {
                palette.danger
            } else {
                palette.border
            }))
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .body()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .px(px(18.))
                    .py(px(S3))
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(
                        div()
                            .flex_1()
                            .semibold()
                            .when(failed, |d| d.text_color(rgb(palette.danger)))
                            .child(self.headline()),
                    )
                    .child(
                        div()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(self.progress()),
                    ),
            )
            .children(rows)
            .children(advice.map(|advice| div().px(px(18.)).py(px(S3)).child(advice)))
            .children(self.trust(palette, cx))
    }

    /// The bastion's key, unknown here, and Trust this key and retry.
    fn trust(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let Some(Outcome::Failed {
            problem: problem @ (ConnectProblem::SshHostUnknown | ConnectProblem::SshHostChanged),
            fingerprint: Some(fingerprint),
            ..
        }) = &self.outcome
        else {
            return None;
        };
        let label = if *problem == ConnectProblem::SshHostChanged {
            "Trust the new key and retry"
        } else {
            "Trust this key and retry"
        };
        let (host, port) = self.bastion.as_ref()?;
        // Copied into the event: the screen keeps its own to show.
        let (event_fingerprint, host, port) = (fingerprint.clone(), host.clone(), *port);
        Some(
            div()
                .px(px(18.))
                .pb(px(S3))
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(code_block(fingerprint, palette))
                .child(
                    div().flex().child(
                        Button::new("trust", label)
                            .kind(Kind::Primary)
                            .small()
                            .render(palette)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(TestEvent::Trust {
                                    host: host.clone(),
                                    port,
                                    fingerprint: event_fingerprint.clone(),
                                });
                            })),
                    ),
                ),
        )
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    /// The headline: testing, how long it took, or what went wrong.
    fn headline(&self) -> String {
        match &self.outcome {
            None => "Testing…".into(),
            Some(Outcome::Passed(tested)) => {
                format!("Connected in {}", units::duration(tested.took))
            }
            Some(Outcome::Failed { problem, .. }) => explain(*problem).0,
        }
    }

    /// "9 checks · 290 ms", "stopped at step 5 of 9", or how far it is.
    fn progress(&self) -> String {
        let total = self.expected.len();
        let failed = self.steps.iter().position(|c| c.level == Level::Failed);
        match (&self.outcome, failed) {
            (_, Some(at)) => format!("stopped at step {} of {total}", at + 1),
            (Some(Outcome::Passed(tested)), None) => {
                format!("{total} checks · {}", units::duration(tested.took))
            }
            // Failed before any step said so: the IO thread went away.
            (Some(Outcome::Failed { .. }), None) => "stopped".into(),
            (None, None) => format!("step {} of {total}", (self.steps.len() + 1).min(total)),
        }
    }

    fn copy_for_dba(&self, cx: &Context<Self>) {
        let said = self
            .steps
            .iter()
            .find(|c| c.level == Level::Failed)
            .and_then(|c| c.error.as_deref())
            .unwrap_or_default();
        let text = format!(
            "Sequelizer can't connect ({}).\nThe server said: {said}\n",
            self.who
        );
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
}

/// A step's name as the list shows it.
fn step_name(step: Step, engine: Engine, level: Option<Level>) -> String {
    match step {
        Step::Dns => "DNS".into(),
        Step::Ssh => "SSH tunnel".into(),
        Step::Tcp => format!("TCP to {}", engine.display_name()),
        // TLS off is a choice, said in the name as well as the detail.
        Step::Tls if level == Some(Level::Note) => "TLS (off)".into(),
        Step::Tls => "TLS".into(),
        Step::SignIn => "Sign in".into(),
        Step::Version => "Version".into(),
        Step::Privileges => "Privileges".into(),
        Step::Extensions => "Extensions".into(),
        Step::Clock => "Clock".into(),
    }
}

const fn level_mark(level: Level, palette: &Palette) -> (Icon, u32) {
    match level {
        Level::Ok => (Icon::Check, palette.ok),
        Level::Note => (Icon::Alert, palette.warning),
        Level::Failed => (Icon::Close, palette.danger),
    }
}

/// Where a step's name sits, and its time: the board's three columns.
const NAME: f32 = 150.;
const TIME: f32 = 64.;
/// The panel on the right, beside the steps.
const SIDE: f32 = 420.;

impl Render for TestScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let crumb = if self.editing {
            "Edit connection · Test"
        } else {
            "New connection · Test"
        };
        if self.compact {
            return self.in_place(palette, cx).into_any_element();
        }
        let failed = matches!(self.outcome, Some(Outcome::Failed { .. }));
        div()
            .id("test-body")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(palette.input))
            .text_color(rgb(palette.work_text))
            .body()
            .child(
                div()
                    .px(px(28.))
                    .py(px(S6))
                    .flex()
                    .flex_col()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(S1))
                            .child(div().small().text_color(rgb(palette.muted)).child(crumb))
                            .child(
                                div()
                                    .headline()
                                    .when(failed, |d| d.text_color(rgb(palette.danger)))
                                    .child(self.headline()),
                            )
                            .child(
                                div()
                                    .text_color(rgb(palette.muted))
                                    .child(self.summary.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(18.))
                            .child(self.steps_card(palette))
                            .child(
                                div()
                                    .w(px(SIDE))
                                    .flex_none()
                                    .flex()
                                    .flex_col()
                                    .gap(px(18.))
                                    .children(self.verdict(palette, cx))
                                    .children(self.reach_card(palette)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl TestScreen {
    /// "What it checked, in order": each step taken, the one running, and
    /// those not reached.
    fn steps_card(&self, palette: &Palette) -> impl IntoElement {
        let stopped = self.outcome.is_some();
        let rows = self.expected.iter().enumerate().map(|(index, step)| {
            let taken = self.steps.iter().find(|c| c.step == *step);
            let running = !stopped && index == self.steps.len();
            self.step_row(*step, taken, running, palette)
        });
        div()
            .flex_1()
            .min_w_0()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(18.))
                    .py(px(S3))
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(div().flex_1().semibold().child("What it checked, in order"))
                    .child(
                        div()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(self.progress()),
                    ),
            )
            .children(rows)
    }

    fn step_row(
        &self,
        step: Step,
        taken: Option<&Checked>,
        running: bool,
        palette: &Palette,
    ) -> Div {
        let mark = match (taken, running) {
            (Some(checked), _) => {
                let (which, color) = level_mark(checked.level, palette);
                icon(which, ICON, color).into_any_element()
            }
            (None, true) => icon(Icon::Play, ICON, palette.accent).into_any_element(),
            (None, false) => div()
                .size(px(ICON))
                .flex()
                .items_center()
                .justify_center()
                .child(crate::ui::dot(palette.strong, 3.))
                .into_any_element(),
        };
        let detail: AnyElement = match (taken, running) {
            (Some(checked), _) => div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(SharedString::from(checked.detail.to_string()))
                .children(checked.error.as_ref().map(|error| {
                    div()
                        .mono()
                        .text_color(rgb(palette.danger))
                        .child(SharedString::from(error.to_string()))
                }))
                .into_any_element(),
            (None, true) => div()
                .text_color(rgb(palette.muted))
                .child("checking…")
                .into_any_element(),
            (None, false) => div()
                .text_color(rgb(palette.muted))
                .child("not reached")
                .into_any_element(),
        };
        div()
            .flex()
            .items_start()
            .gap(px(S3))
            .px(px(18.))
            .py(px(10.))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(div().pt(px(1.)).child(mark))
            .child(div().w(px(NAME)).flex_none().medium().child(step_name(
                step,
                self.engine,
                taken.map(|c| c.level),
            )))
            .child(div().flex_1().min_w_0().child(detail))
            .child(
                div()
                    .w(px(TIME))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .mono()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .children(taken.map(|c| millis(c.took))),
            )
    }

    /// Ready to save, or what stopped it and what to do.
    fn verdict(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let back = || {
            Button::new("back-to-edit", "Back to edit")
                .render(palette)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(TestEvent::Back)))
        };
        let buttons = |first: AnyElement| div().flex().gap(px(S2)).child(first).child(back());
        match self.outcome.as_ref()? {
            Outcome::Passed(_) => {
                let noted = self.steps.iter().any(|c| c.level == Level::Note);
                let words = match (self.protection, noted) {
                    (Protection::Protected, _) => {
                        "Everything works. Protected connections are marked in red, and the assistant only suggests SQL here."
                    }
                    (_, true) => {
                        "Everything works. The notes on the left say what some screens will do without."
                    }
                    (_, false) => "Everything works.",
                };
                Some(
                    card(palette)
                        .border_color(rgb(palette.ok))
                        .child(
                            div()
                                .title()
                                .text_color(rgb(palette.ok))
                                .child("Ready to save"),
                        )
                        .child(div().child(words))
                        .child(buttons(
                            Button::new("save-open", "Save and open")
                                .kind(Kind::Primary)
                                .render(palette)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(TestEvent::SaveAndOpen);
                                }))
                                .into_any_element(),
                        ))
                        .into_any_element(),
                )
            }
            Outcome::Failed {
                problem,
                message,
                fingerprint,
            } => {
                let (title, advice) = explain(*problem);
                let mut failure = card(palette)
                    .border_color(rgb(palette.danger))
                    .child(div().title().text_color(rgb(palette.danger)).child(title))
                    .child(div().child(advice));
                // Stopped before any step said why (the Keychain, say):
                // the message goes here instead of under a step.
                if !self.steps.iter().any(|c| c.level == Level::Failed) {
                    failure = failure.child(code_block(message, palette));
                }
                let first = match (problem, fingerprint, &self.bastion) {
                    (
                        ConnectProblem::SshHostUnknown | ConnectProblem::SshHostChanged,
                        Some(fingerprint),
                        Some((host, port)),
                    ) => {
                        failure = failure.child(code_block(fingerprint, palette));
                        // Copied into the event: the screen keeps its own
                        // to show.
                        let (fingerprint, host, port) = (fingerprint.clone(), host.clone(), *port);
                        Button::new("trust", "Trust this key and retry")
                            .kind(Kind::Primary)
                            .render(palette)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(TestEvent::Trust {
                                    host: host.clone(),
                                    port,
                                    fingerprint: fingerprint.clone(),
                                });
                            }))
                            .into_any_element()
                    }
                    (ConnectProblem::NotAllowed, _, _) => Button::new("copy-dba", "Copy for a DBA")
                        .render(palette)
                        .on_click(cx.listener(|screen, _, _, cx| screen.copy_for_dba(cx)))
                        .into_any_element(),
                    _ => Button::new("retry", "Test again")
                        .kind(Kind::Primary)
                        .render(palette)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(TestEvent::Retry)))
                        .into_any_element(),
                };
                Some(failure.child(buttons(first)).into_any_element())
            }
        }
    }

    /// "What this login can see", once the test passed.
    fn reach_card(&self, palette: &Palette) -> Option<impl IntoElement> {
        let Some(Outcome::Passed(tested)) = &self.outcome else {
            return None;
        };
        let lines = tested.reach.iter().map(|reach| {
            let (which, color) = level_mark(reach.level, palette);
            div()
                .flex()
                .items_start()
                .gap(px(10.))
                .child(div().pt(px(1.)).child(icon(which, ICON, color)))
                .child(div().flex_1().min_w_0().child(reach_line(
                    &reach.what,
                    &reach.because,
                    palette,
                )))
        });
        Some(
            card(palette)
                .gap(px(10.))
                .child(div().semibold().child("What this login can see"))
                .children(lines)
                .child(note_text(
                    palette,
                    "Missing pieces never block you: the screens that need them say what is missing and how to add it.",
                )),
        )
    }
}

/// "Query statistics (`pg_stat_statements` 1.10)": what, then why in muted
/// ink, as one run of text that wraps.
fn reach_line(what: &str, because: &str, palette: &Palette) -> StyledText {
    let text = format!("{what} ({because})");
    let muted = HighlightStyle {
        color: Some(rgb(palette.muted).into()),
        ..HighlightStyle::default()
    };
    let muted_range = what.len()..text.len();
    StyledText::new(text).with_highlights([(muted_range, muted)])
}

fn code_block(text: &str, palette: &Palette) -> Div {
    div()
        .px(px(S3))
        .py(px(10.))
        .rounded(px(RADIUS))
        .bg(rgb(palette.input))
        .mono()
        .child(SharedString::from(text.to_owned()))
}

/// A step's time as the board writes it: "12 ms".
fn millis(took: Duration) -> String {
    format!("{} ms", took.as_millis())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sequelizer_engine::{Engine, Level, Step};

    use super::{millis, step_name};

    #[test]
    fn steps_read_as_the_board_names_them() {
        assert_eq!(
            step_name(Step::Tcp, Engine::Postgres, None),
            "TCP to PostgreSQL"
        );
        assert_eq!(
            step_name(Step::Tls, Engine::Postgres, Some(Level::Note)),
            "TLS (off)"
        );
        assert_eq!(
            step_name(Step::Tls, Engine::Postgres, Some(Level::Ok)),
            "TLS"
        );
        assert_eq!(millis(Duration::from_micros(12_400)), "12 ms");
    }
}
