//! The window's frame, drawn from the shell's state on each frame: the
//! title bar, the section rail, the list, the tab strip over the editor
//! and results (the bars between them are `run_bar`'s), and the status bar. Sizes come from
//! `theme::size`, type from `theme::ty`, pieces from `ui`.

use gpui::{
    AnyView, ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, WindowControlArea, div, prelude::*,
    px, relative, rgb,
};

use super::run_bar::{blank_query, rows_here};
use super::sections::{Section, go_to_anything};
use super::{LastRun, Link, NewTab, Panel, QueryTab, Shell};
use crate::assets::Icon;
use crate::grid::ResultGrid;
use crate::theme::Palette;
use crate::theme::size::{
    ICON_SMALL, PAGE, RADIUS, RADIUS_SMALL, S2, S3, S4, STATUS, TABS, TIGHT, TITLE_BAR,
};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot, icon, icon_button, tip};
use crate::units;

/// Room for the window's own three buttons, and a little after.
const LIGHTS: f32 = 72.;

/// A tab is no wider than this; its title is cut to fit.
const TAB_MAX: f32 = 200.;

impl Shell {
    /// Across the top: the database the window holds and its environment
    /// in the middle, pressed to go to another; ⌘O at the end. The window
    /// drags by the bar; a double click zooms, as on any Mac window.
    pub(super) fn title_bar(
        &self,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("title-bar")
            .window_control_area(WindowControlArea::Drag)
            .on_click(cx.listener(|_, event: &ClickEvent, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            }))
            .h(px(TITLE_BAR))
            .flex_none()
            .flex()
            .items_center()
            .px(px(S2))
            .bg(rgb(palette.title_bar))
            .border_b_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(palette.title_text))
            // The same width either side, so the name sits in the middle;
            // the system draws its buttons over the first.
            .child(
                div()
                    .flex_1()
                    .flex_basis(px(0.))
                    .flex()
                    .pl(px(LIGHTS))
                    .children(self.arrows(palette, cx)),
            )
            .child(self.place(window, palette, cx))
            .child(
                div()
                    .flex_1()
                    .flex_basis(px(0.))
                    .flex()
                    .justify_end()
                    // Once there is something to go to.
                    .when(self.link.connection().is_some(), |end| {
                        end.child(go_to_anything(palette, cx))
                    }),
            )
    }

    /// Tabs, and the active tab's editor, its run bar and its results.
    pub(super) fn work_area(
        &self,
        page: Option<AnyView>,
        panel: f32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let Some(tab) = self.active_tab() else {
            return div().flex_1();
        };
        if tab.waiting.is_some() || tab.object.is_some() {
            return self.object_area(tab, page, panel, palette, cx);
        }
        let under = self
            .optimise_under(tab, palette, cx)
            .or_else(|| self.monitor_under(tab, palette, cx));
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .relative()
            .child(self.tab_strip(palette, cx))
            .children(self.came_bar(palette, cx))
            .children(self.optimise_bar(palette, cx))
            .children(self.monitor_bar(palette, cx))
            .children(self.comments_bar(palette, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .relative()
                            .flex_basis(relative(tab.split))
                            .flex_grow(1.)
                            .min_h_0()
                            .bg(rgb(palette.work))
                            .child(tab.editor.clone())
                            .when(tab.editor.read(cx).is_blank(), |d| {
                                d.child(blank_query(self.ai_on(cx), palette))
                            }),
                    )
                    .child(self.run_bar(tab, palette, cx))
                    .child(
                        div()
                            .flex_basis(relative(1.0 - tab.split))
                            .flex_grow(1.)
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .relative()
                            .children(self.results_bar(tab, panel, palette, cx))
                            .child(div().flex_1().min_h_0().map(|d| match tab.panel {
                                _ if under.is_some() => d.children(under),
                                _ if !Self::has_results(tab, cx) => d.child(rows_here(palette)),
                                Panel::Result(_) => {
                                    let rows = self.rows_and_chart(tab, panel, palette, cx);
                                    d.child(self.with_reader(tab, rows, panel, cx))
                                }
                                // Entity handles are cheap references.
                                Panel::Chart => d.child(tab.chart.clone()),
                                Panel::Plan => d.child(tab.plan.clone()),
                                // Drawn above, once there is something to say.
                                Panel::Check => d,
                            }))
                            .children(self.carried_card(tab, palette, cx)),
                    ),
            )
    }

    /// An object's tab: its view, or, not connected yet, how that goes.
    fn object_area(
        &self,
        tab: &QueryTab,
        page: Option<AnyView>,
        panel: f32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        // Neither the database's page nor a tab brought back has anything
        // to say before then.
        let unread = tab.waiting.is_some()
            || tab
                .object
                .as_ref()
                .is_some_and(super::ObjectTab::is_arrived);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .relative()
            .child(self.tab_strip(palette, cx))
            .children(self.lost_banner(palette, cx))
            .children(self.came_bar(palette, cx))
            .child(div().flex_1().min_h_0().w_full().map(|area| {
                if unread && self.link.connection().is_none() {
                    area.child(self.not_open(palette))
                } else if let Some(page) = page {
                    area.child(self.with_reader(tab, page.into_any_element(), panel, cx))
                } else {
                    // Read on the next frame.
                    area.bg(rgb(palette.work))
                }
            }))
    }

    /// The tabs of the section in front. The active one joins the surface
    /// below it.
    fn tab_strip(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let section = self.section();
        let tabs = self.tabs_of(section).map(|(index, tab)| {
            let here = index == self.active;
            let group = SharedString::from(format!("tab-{}", tab.number));
            let hover = palette.hover_side;
            div()
                .id(("tab", tab.number))
                .group(group.clone())
                .relative()
                .h_full()
                .max_w(px(TAB_MAX))
                .flex()
                .items_center()
                .gap(px(TIGHT))
                .pl(px(S3))
                .pr(px(TIGHT))
                .body()
                .cursor_pointer()
                .when(here, |d| {
                    d.bg(rgb(palette.work))
                        .medium()
                        .text_color(rgb(palette.work_text))
                })
                .when(!here, |d| {
                    d.text_color(rgb(palette.muted))
                        .hover(move |s| s.bg(rgb(hover)))
                })
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.show_tab(index, window, cx);
                }))
                .child(tab_mark(tab, palette, cx))
                .child(
                    div()
                        .truncate()
                        .when(tab.preview, Styled::italic)
                        .child(tab.name()),
                )
                .children(tab_beside(tab, palette, cx))
                .child(close_slot(tab, (index, group), palette, cx))
                .when_some(tab.file(), |d, file| {
                    d.tooltip(tip(super::table::shown(file), None))
                })
        });
        div()
            .h(px(TABS))
            .flex_none()
            .flex()
            .items_center()
            .bg(rgb(palette.tabs))
            .border_b_1()
            .border_color(rgb(palette.border))
            .children(tabs)
            .when(section == Section::Query, |strip| {
                strip.child(
                    div().px(px(TIGHT)).child(
                        icon_button("new-tab", Icon::Plus, palette.muted, palette)
                            .tooltip(tip("New query tab", Some("⌘T")))
                            .on_click(cx.listener(|_, _, window, cx| {
                                window.dispatch_action(Box::new(NewTab), cx);
                            })),
                    ),
                )
            })
    }

    /// Where the database's page or an object's will be, until it can be
    /// read.
    fn not_open(&self, palette: &Palette) -> Div {
        let said = if self.is_offline() {
            "Its tables show here once you’re connected. The queries, questions and \
             conversations you saved are in the sections at the left."
        } else {
            "Connecting…"
        };
        div()
            .size_full()
            .px(px(PAGE))
            .py(px(S4))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(S3))
            .bg(rgb(palette.page))
            .text_color(rgb(palette.work_text))
            .child(div().title().child(self.label()))
            .child(div().body().text_color(rgb(palette.muted)).child(said))
    }

    /// Connection health, then the active tab's last run and the cursor.
    /// Always there, and only ever what is true now.
    /// The status bar's light and words for the connection.
    fn connection_state(&self, palette: &Palette) -> (u32, String) {
        match (&self.link, self.reconnecting()) {
            (_, Some(attempt)) => (
                palette.warning,
                format!("Reconnecting… try {attempt} of {}", super::moving::TRIES),
            ),
            (Link::Connecting { .. }, None) => (palette.amber, "Connecting…".to_owned()),
            (Link::Open { connection, .. }, None) => (palette.ok, connection.engine_said()),
            // The bar at the top says why.
            (Link::Offline { .. }, None) => (palette.warning, "Not connected".to_owned()),
        }
    }

    pub(super) fn status_bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let (light, state) = self.connection_state(palette);
        let card_open = self.moving.card.is_some();
        let environment = self.environment().map(|environment| {
            div()
                .flex()
                .items_center()
                .gap(px(S3))
                .child(separator(palette))
                .child(
                    div()
                        .semibold()
                        .text_color(rgb(palette.hue(environment.hue)))
                        .child(environment.name.to_string()),
                )
        });
        // Work's facts (the last run, edits, the cursor) aren't a full page's.
        let tab = self.active_tab().filter(|_| !self.off_work());
        let last = tab.and_then(|tab| match (&tab.running, tab.last) {
            (Some(_), _) => Some(("Running…".to_owned(), palette.accent)),
            (None, Some(last)) if last.failed => Some((
                format!("Failed after {}", units::duration(last.took)),
                palette.danger,
            )),
            (None, Some(last)) => Some((last_words(last), palette.status_text)),
            (None, None) => None,
        });
        let pending = tab.and_then(|tab| Self::pending_edits(tab, palette, cx));
        // An object's tab has no editor showing, so no cursor to place.
        let cursor = tab.filter(|tab| tab.object.is_none()).map(|tab| {
            let (line, column) = tab.editor.read(cx).cursor();
            format!("Ln {line}, Col {column}")
        });
        div()
            .h(px(STATUS))
            .flex_none()
            .px(px(S3))
            .flex()
            .items_center()
            .gap(px(S3))
            .bg(rgb(palette.status))
            .border_t_1()
            .border_color(rgb(palette.border))
            .caption()
            .tabular()
            .text_color(rgb(palette.status_text))
            .when(self.reconnecting().is_some(), |d| {
                d.bg(rgb(palette.pending)).text_color(rgb(palette.warning))
            })
            .child(
                div()
                    .relative()
                    .min_w_0()
                    .child(
                        div()
                            .id("connection-status")
                            .flex()
                            .items_center()
                            .gap(px(TIGHT))
                            .min_w_0()
                            .px(px(TIGHT))
                            .mx(px(-6.))
                            .rounded(px(RADIUS))
                            .cursor_pointer()
                            .when(card_open, |d| d.bg(rgb(palette.hover_side)))
                            .hover(|s| s.bg(rgb(palette.hover_side)))
                            .child(dot(light, 7.))
                            .child(div().truncate().child(state))
                            .on_click(cx.listener(|shell, _, _, cx| shell.toggle_card(cx))),
                    )
                    .children(self.connection_card(palette, cx)),
            )
            .children(environment)
            .child(div().flex_1())
            .children(
                last.filter(|_| pending.is_none())
                    .map(|(text, ink)| div().text_color(rgb(ink)).child(text)),
            )
            .children(pending)
            .children(cursor.map(|cursor| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(separator(palette))
                    .child(cursor)
            }))
    }
}

impl Shell {
    /// A table's edits waiting to be committed: how many, and the way to
    /// review or drop them.
    fn pending_edits(tab: &QueryTab, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let view = tab.object.as_ref()?.table()?;
        let edits = tab.results.read(cx).edits().counts().edits();
        if edits == 0 {
            return None;
        }
        let count = u64::try_from(edits).unwrap_or(u64::MAX);
        // Entity handles are cheap references, one for each button.
        let (review, results) = (view.clone(), tab.results.clone());
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    div()
                        .semibold()
                        .text_color(rgb(palette.warning))
                        .child(format!("{} pending", units::count(count, "edit", "edits"))),
                )
                .child(
                    Button::new("edits-review", "Review & commit…")
                        .kind(Kind::Primary)
                        .small()
                        .render(palette)
                        .on_click(move |_, window, cx| {
                            review.update(cx, |view, cx| view.open_review(window, cx));
                        }),
                )
                .child(
                    Button::new("edits-discard", "Discard")
                        .kind(Kind::Secondary)
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| {
                            results.update(cx, ResultGrid::discard_edits);
                        }),
                ),
        )
    }
}

/// A tab's end: Close on hover, else a dot while it holds what isn't saved
/// yet.
fn close_slot(
    tab: &QueryTab,
    (index, group): (usize, SharedString),
    palette: &Palette,
    cx: &Context<Shell>,
) -> impl IntoElement {
    div()
        .relative()
        .flex_none()
        .when(tab.is_changed(), |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .group_hover(group.clone(), Styled::invisible)
                    .debug_selector(|| "tab-changed".to_owned())
                    .child(div().size(px(6.)).rounded_full().bg(rgb(palette.muted))),
            )
        })
        .child(
            div()
                .id(("close-tab", tab.number))
                .size(px(18.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_SMALL))
                // Close shows on hover, so a row of tabs reads as names.
                .invisible()
                .group_hover(group, Styled::visible)
                .hover(|s| s.bg(rgb(palette.line)))
                .tooltip(tip("Close tab", Some("⌘W")))
                .child(icon(Icon::Close, ICON_SMALL, palette.muted))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    cx.stop_propagation();
                    shell.ask_close(index, window, cx);
                })),
        )
}

/// What a tab is, before its title: a query's icon, quiet, in the accent
/// while it runs and with a small red dot after it failed; a table's kind
/// mark, as in the explorer.
fn tab_mark(tab: &QueryTab, palette: &Palette, cx: &gpui::App) -> gpui::AnyElement {
    if let Some(object) = &tab.object {
        let (which, ink) = object.mark(palette, cx);
        return icon(which, ICON_SMALL, ink).into_any_element();
    }
    if let Some(waiting) = &tab.waiting {
        let (which, ink) = super::kind_mark(waiting.kind, palette);
        return icon(which, ICON_SMALL, ink).into_any_element();
    }
    let running = tab.running.is_some();
    let failed = tab.last.is_some_and(|last| last.failed) && !running;
    let ink = if running {
        palette.accent
    } else {
        palette.muted
    };
    div()
        .relative()
        .flex_none()
        .child(icon(Icon::Code, ICON_SMALL, ink))
        .when(failed, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .right(px(-3.))
                    .size(px(5.))
                    .rounded_full()
                    .bg(rgb(palette.danger)),
            )
        })
        .into_any_element()
}

/// A thin upright rule between status bar facts.
fn separator(palette: &Palette) -> Div {
    div().w(px(1.)).h(px(12.)).bg(rgb(palette.strong))
}

/// The status bar's words for a finished statement.
fn last_words(last: LastRun) -> String {
    let took = units::duration(last.took);
    match (last.rows, last.paged) {
        (Some(rows), _) => format!("{} in {took}", units::count(rows, "row", "rows")),
        (None, true) => format!("First page in {took}"),
        (None, false) => format!("Done in {took}"),
    }
}

/// What a tab says beside its title: where carried SQL came from ("from
/// staging"), or a comparison's two environments.
fn tab_beside(tab: &QueryTab, palette: &Palette, cx: &gpui::App) -> Option<Div> {
    tab.arrived
        .as_ref()
        .map(|arrived| format!("from {}", arrived.from))
        .or_else(|| tab.object.as_ref().and_then(|o| o.between(cx)))
        .map(|beside| {
            div()
                .flex_none()
                .caption()
                .text_color(rgb(palette.muted))
                .child(beside)
        })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{LastRun, last_words};

    #[test]
    fn a_paged_result_says_its_time_is_the_first_pages() {
        let last = |rows, paged| LastRun {
            took: Duration::from_millis(9),
            rows,
            paged,
            failed: false,
        };
        assert_eq!(last_words(last(None, true)), "First page in 9 ms");
        assert_eq!(last_words(last(Some(3), true)), "3 rows in 9 ms");
        assert_eq!(last_words(last(Some(1), false)), "1 row in 9 ms");
        assert_eq!(last_words(last(None, false)), "Done in 9 ms");
    }
}
