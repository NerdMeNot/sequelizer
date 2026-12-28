//! The two bars between a query and its rows. Under the editor: Run, what
//! else can be asked of the statement, and the person's transaction while
//! one is open; its top edge is the divider. Over the rows: which result
//! or plan is shown, how many rows and how long, and Export.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::*, px, rgb, rgba,
};
use sequelizer_engine::plan::Explain;

use super::links::AsQuestion;
use super::{Link, Panel, QueryTab, Shell};
use crate::assets::Icon;
use crate::grid::ResultGrid;
use crate::sideways::across;
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON, RADIUS_SMALL, RESULTS_BAR, RUN_BAR, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, keys_chip, segmented};

/// The divider's grip: wider than the line drawn, so it is easy to catch.
const GRIP: f32 = 7.;
/// Room for "Cancel", the widest Run gets.
const RUN: f32 = 100.;
/// Room for "Update question", as wide as it gets.
const SAVE: f32 = 152.;
/// Where the blank query's words sit: on the first line, past the cursor.
const BLANK_TOP: f32 = 10.;
const BLANK_LEFT: f32 = 48.;

impl Shell {
    /// Under the editor: Run and Explain, then, at the end, Ask and Save.
    pub(super) fn run_bar(
        &self,
        tab: &QueryTab,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let running = tab.running.is_some();
        let connected = self.link.connection().is_some();
        let words = connected && self.writes_here(&tab.editor, cx);
        // Words aren't SQL yet: there is nothing to plan or keep.
        let blank = words || tab.editor.read(cx).is_blank();
        div()
            .relative()
            .h(px(RUN_BAR))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(TIGHT))
            .px(px(S3))
            .bg(rgb(palette.work))
            .border_t_1()
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(Self::run_button(
                running,
                connected,
                (words, self.editing.is_some()),
                palette,
                cx,
            ))
            .when(connected, |bar| {
                bar.child(
                    Button::new("explain-query", "Explain")
                        .kind(Kind::Quiet)
                        .icon(Icon::Steps)
                        .disabled(running || blank)
                        .render(palette)
                        .debug_selector(|| "explain-query".to_owned())
                        .on_click(cx.listener(|shell, _, _, cx| {
                            if let Some(tab) = shell.active_tab() {
                                tab.editor
                                    .update(cx, |editor, cx| editor.explain(Explain::Plan, cx));
                            }
                        })),
                )
                .when(self.can().statement_stats, |bar| {
                    bar.child(Self::optimise_button(tab, running || blank, palette, cx))
                })
            })
            .children(self.link_note(palette))
            .children(self.transaction_marker(running, palette, cx))
            .child(div().flex_1())
            .when(connected && self.ai_on(cx), |bar| {
                bar.child(
                    Button::new("ask-about-query", "Ask about it")
                        .kind(Kind::Quiet)
                        .icon(Icon::Chat)
                        .disabled(blank)
                        .render(palette)
                        .debug_selector(|| "ask-about-query".to_owned())
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.ask_about_query(window, cx);
                        })),
                )
            })
            .when(connected, |bar| {
                bar.children(tab.question.as_ref().map(|question| {
                    // As wide either way: nothing moves once it is changed.
                    div().flex_none().w(px(SAVE)).flex().justify_end().child(
                        question_button(question)
                            .disabled(blank)
                            .render(palette)
                            .debug_selector(|| "save-question".to_owned())
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.save_or_show_question(window, cx);
                            })),
                    )
                }))
            })
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        Button::new("save-menu", "Save")
                            .icon(Icon::Bookmark)
                            .menu()
                            .disabled(blank)
                            .render(palette)
                            .debug_selector(|| "save-menu".to_owned())
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.saving.menu = !blank;
                                cx.notify();
                            })),
                    )
                    .when(self.saving.menu, |d| {
                        d.child(Self::save_menu(tab, palette, cx))
                    }),
            )
            .child(self.divider(palette, cx))
            // Over the bar but for Run, which tries at once, so nothing
            // around it moves.
            .children(self.lost_banner(palette, cx).map(|banner| {
                let after_run = S3 + RUN + S3;
                banner.absolute().inset_0().left(px(after_run))
            }))
    }

    /// Run, or Cancel while it runs: safe to press, so it is not red.
    /// Where plain words stand it writes them as SQL instead.
    fn run_button(
        running: bool,
        connected: bool,
        (words, writing): (bool, bool),
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let button = if running {
            Button::new("run", "Cancel")
                .kind(Kind::Secondary)
                .icon(Icon::Stop)
                .keys("⌘.")
        } else if words {
            Button::new("run", "Write")
                .kind(Kind::Primary)
                .icon(Icon::Code)
                .keys("⌘↵")
                .disabled(writing)
        } else {
            Button::new("run", "Run")
                .kind(Kind::Primary)
                .icon(Icon::Play)
                .keys("⌘↵")
                .disabled(!connected)
        };
        button
            .render(palette)
            // As wide whatever it says: nothing beside it moves.
            .min_w(px(RUN))
            .justify_center()
            .debug_selector(|| "run".to_owned())
            .on_click(cx.listener(move |shell, _, window, cx| {
                if running {
                    window.dispatch_action(Box::new(crate::Cancel), cx);
                } else if let Some(tab) = shell.active_tab() {
                    tab.editor.update(cx, |editor, cx| editor.run_statement(cx));
                }
            }))
    }

    /// Why nothing can run yet.
    fn link_note(&self, palette: &Palette) -> Option<Div> {
        let note = div()
            .flex()
            .items_center()
            .gap(px(S2))
            .small()
            .text_color(rgb(palette.muted));
        match &self.link {
            Link::Open { .. } => None,
            Link::Connecting { .. } => Some(note.child("Connecting…")),
            Link::Offline { .. } => Some(
                note.child(icon(Icon::Alert, ICON, palette.amber))
                    .child("Not connected"),
            ),
        }
    }

    /// The bar's top edge, dragged to give the editor or its rows more
    /// room.
    fn divider(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let accent = palette.focus;
        div()
            .id("divider")
            .absolute()
            .left_0()
            .right_0()
            .top(px(-GRIP / 2.))
            .h(px(GRIP))
            .cursor_row_resize()
            .when(self.dragging, |d| d.bg(rgba(accent)))
            .hover(move |s| s.bg(rgba(accent)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|shell, _, _, cx| {
                    shell.dragging = true;
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    /// The person's transaction, once they typed BEGIN: how long and how
    /// much, with Commit and Roll back. Nothing while there is none.
    fn transaction_marker(
        &self,
        running: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        self.link.connection()?;
        let state = self.txn.state();
        let (words, warns) = self.txn.words(std::time::Instant::now())?;
        let failed = state == sequelizer_engine::Transaction::Failed;
        // A tinted pill: amber while open, its words red once it has sat
        // idle too long, all red once it failed.
        let (ground, ink) = match (failed, warns) {
            (true, _) => (palette.removed, palette.danger),
            (false, true) => (palette.pending, palette.danger),
            (false, false) => (palette.pending, palette.warning),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(TIGHT))
                        .min_w_0()
                        .px(px(S2))
                        .py(px(HAIR))
                        .rounded(px(RADIUS_SMALL))
                        .bg(rgb(ground))
                        .small()
                        .tabular()
                        .text_color(rgb(ink))
                        .child(div().size(px(7.)).rounded_full().bg(rgb(ink)).flex_none())
                        .child(div().truncate().child(words)),
                )
                .when(!failed, |d| {
                    d.child(
                        Button::new("commit", "Commit")
                            .kind(Kind::Secondary)
                            .small()
                            .disabled(running)
                            .render(palette)
                            .on_click(cx.listener(|shell, _, _, cx| shell.run_own("COMMIT", cx))),
                    )
                })
                .child(
                    Button::new("rollback", "Roll back")
                        .kind(Kind::Secondary)
                        .small()
                        .disabled(running)
                        .render(palette)
                        .on_click(cx.listener(|shell, _, _, cx| shell.run_own("ROLLBACK", cx))),
                ),
        )
    }

    /// Whether the tab has anything to show under its run bar: nothing has
    /// been run or explained in a new one.
    pub(super) fn has_results(tab: &QueryTab, cx: &gpui::App) -> bool {
        tab.running.is_some()
            || tab.plan.read(cx).has_anything()
            || !tab.results.read(cx).is_empty()
            || tab.panel == Panel::Check
    }

    /// Over the rows: each result and the plan to pick from, the rows and
    /// their time. Nothing until there is a result.
    pub(super) fn results_bar(
        &self,
        tab: &QueryTab,
        panel: f32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let panels = Self::panels(tab, palette, cx);
        // A plan alone says everything itself: nothing to pick from.
        let nothing = panels.is_none() && matches!(tab.panel, Panel::Plan | Panel::Check);
        if nothing || !Self::has_results(tab, cx) {
            return None;
        }
        let running = tab.running.is_some();
        let shown = tab.shown().read(cx).summary();
        let on_rows = !matches!(tab.panel, Panel::Plan | Panel::Check);
        let (countable, counting) = shown
            .as_ref()
            .filter(|_| on_rows)
            .map_or((false, false), |s| (s.countable, s.counting));
        // A run of several sums itself up; one statement, its result. The
        // plan says what it found itself.
        let summary = on_rows
            .then(|| {
                tab.batch
                    .words(running)
                    .or_else(|| shown.map(|s| (s.text, s.failed)))
            })
            .flatten();
        let exportable = on_rows && !running && tab.shown().read(cx).columns().is_some();
        let results = tab.shown().downgrade();
        Some(
            div()
                .h(px(RESULTS_BAR))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(S2))
                .px(px(S3))
                .bg(rgb(palette.work))
                .children(panels)
                .children(summary.map(|(text, failed)| {
                    div()
                        .small()
                        .tabular()
                        .truncate()
                        .text_color(rgb(if failed {
                            palette.danger
                        } else {
                            palette.muted
                        }))
                        .child(text)
                }))
                .when(countable, |d| {
                    d.child(
                        Button::new("count-rows", "Count rows")
                            .kind(Kind::Quiet)
                            .small()
                            .render(palette)
                            .on_click(move |_, _, cx| {
                                // The tab closed meanwhile: nothing to count.
                                results.update(cx, ResultGrid::count).ok();
                            }),
                    )
                })
                .when(counting, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(TIGHT))
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(keys_chip("⌘.", palette, false))
                            .child("stops counting"),
                    )
                })
                .child(div().flex_1())
                .children(self.beside_button(tab, panel, palette, cx))
                .when(exportable, |d| {
                    d.child(
                        Button::new("export-open", "Export")
                            .kind(Kind::Quiet)
                            .icon(Icon::Out)
                            .render(palette)
                            .debug_selector(|| "export-open".to_owned())
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.export_rows(window, cx);
                            })),
                    )
                }),
        )
    }

    /// What can be shown under the run bar: a result for each statement
    /// reached, and the plan once one was asked for. Nothing to pick while
    /// there is one of them.
    fn panels(
        tab: &QueryTab,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let running = tab.running.is_some();
        let several = tab.batch.is_several();
        // A statement only planned has no rows to go to.
        let ran = running || !tab.results.read(cx).is_empty();
        let drawable = ran && !several && tab.results.read(cx).columns().is_some();
        let chart = drawable.then(|| (Panel::Chart, "Chart".into(), None));
        let results = (0..tab.batch.len().max(1))
            .filter(|_| ran)
            .filter(|&index| !several || tab.batch.reached(index))
            .map(|index| {
                let label: SharedString = if several {
                    tab.batch.label(index, running).into()
                } else {
                    "Rows".into()
                };
                (Panel::Result(index), label, None)
            });
        let plan = tab
            .plan
            .read(cx)
            .has_anything()
            .then(|| (Panel::Plan, "Plan".into(), None));
        let compares = tab.from.as_ref().is_some_and(|f| f.compares());
        let checked = (tab.check.is_some() || (compares && tab.panel == Panel::Check)).then(|| {
            let label = if compares { "Compared" } else { "Optimise" };
            (Panel::Check, label.into(), None)
        });
        let choices: Vec<(Panel, SharedString, Option<u32>)> =
            results.chain(chart).chain(plan).chain(checked).collect();
        if choices.len() < 2 {
            return None;
        }
        // Many statements run at once scroll sideways, the bar never grows.
        Some(across(
            "panels",
            div().min_w_0().child(segmented(
                palette,
                "panel",
                choices,
                tab.panel,
                cx,
                |shell, panel, _, cx| shell.show_panel(panel, cx),
            )),
        ))
    }
}

/// A query tab's: the same, or, its SQL changed since, to give the question
/// what was changed.
fn question_button(question: &AsQuestion) -> Button {
    if question.changed {
        Button::new("save-question", "Update question")
            .icon(Icon::Question)
            .kind(Kind::Secondary)
    } else {
        save_button("save-question", Some(question.id))
    }
}

/// "Save as question", or the way to it once it is one.
pub(super) fn save_button(id: impl Into<gpui::ElementId>, question: Option<i64>) -> Button {
    match question {
        Some(_) => Button::new(id, "Saved. Open it").icon(Icon::Check),
        None => Button::new(id, "Save as question").icon(Icon::Bookmark),
    }
}

/// On a blank query's first line: what to do. It takes no clicks; typing
/// replaces it.
pub(super) fn blank_query(ai: bool, palette: &Palette) -> impl IntoElement {
    div()
        .absolute()
        .top(px(BLANK_TOP))
        .left(px(BLANK_LEFT))
        .right(px(S4))
        .text_color(rgb(palette.muted))
        .child(if ai {
            "Type SQL, or say what you want in plain words and press ⌘↵."
        } else {
            "Type SQL. Names complete as you go."
        })
}

/// Before anything has run.
pub(super) fn rows_here(palette: &Palette) -> impl IntoElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(palette.work))
        .text_color(rgb(palette.muted))
        .child("Rows show here.")
}
