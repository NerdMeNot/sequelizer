//! Beside the rail: the dashboards, or while one is being changed the
//! questions that can be put on it.

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Render, Styled, Window, div, prelude::*,
    px, rgb,
};
use sequelizer_store::Dashboard;

use super::edit::What;
use super::side::question_row;
use super::{Dashboards, DashboardsEvent};
use crate::assets::Icon;
use crate::shell::filters::holds;
use crate::shell::flat::{list_empty, list_heading, list_row};
use crate::theme::Palette;
use crate::theme::size::{ICON, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{icon, icon_button, tip};

/// Nothing is drawn at the pointer: the tile itself is, on the board.
pub(super) struct Unseen;

impl Render for Unseen {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

impl Dashboards {
    /// The dashboards the search finds, or all of them.
    pub(super) fn found(&self, cx: &App) -> Vec<&Dashboard> {
        let typed = self.search.read(cx).text().trim();
        self.list
            .iter()
            .filter(|dashboard| holds(&dashboard.board.name, typed))
            .collect()
    }

    /// The list beside the page; while a side panel is open over a
    /// dashboard being changed, it gives the tiles its room.
    pub(super) fn beside(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let edit = self.open.as_ref().and_then(|open| open.edit.as_ref());
        match edit {
            None => Some(self.dashboards(palette, cx)),
            Some(edit) if matches!(edit.side, super::side::Side::None) => {
                Some(self.to_put_on(palette, cx))
            }
            Some(_) => None,
        }
    }

    fn dashboards(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let shown = self.shown();
        let rows = self.found(cx).into_iter().map(|dashboard| {
            let id = dashboard.id;
            let on = shown == Some(id);
            list_row(palette)
                .id(("dashboard", id.unsigned_abs()))
                .debug_selector(move || format!("dashboard-{id}"))
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(palette.selection)).medium())
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
                .child(icon(Icon::Overview, ICON, palette.rail_ink))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(dashboard.board.name.to_string()),
                )
                .child(
                    div()
                        .flex_none()
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(dashboard.board.tiles.len().to_string()),
                )
                .on_click(cx.listener(move |view, _, _, cx| view.show(id, cx)))
        });
        let none = self.loaded && self.list.is_empty();
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(rgb(palette.tree_text))
            .child(
                div()
                    .flex_none()
                    .px(px(S2))
                    .pt(px(S3))
                    .pb(px(S1))
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    // An entity handle is a cheap reference.
                    .child(div().flex_1().min_w_0().child(self.search.clone()))
                    .child(
                        icon_button("dashboard-new", Icon::Plus, palette.muted, palette)
                            .debug_selector(|| "dashboard-new".to_owned())
                            .tooltip(tip("New dashboard", None))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.start_new(None, window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .id("dashboards")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(S2))
                    .child(list_heading("Dashboards", palette))
                    .children(rows)
                    .when(none, |d| {
                        d.child(list_empty(
                            "None yet",
                            "Put a few questions side by side with +.",
                            palette,
                        ))
                    }),
            )
            .into_any_element()
    }

    /// Every question, to press or drag onto the dashboard being changed.
    fn to_put_on(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let typed = self.search.read(cx).text().trim();
        let there = self
            .open
            .as_ref()
            .map_or_default(|open| open.board.questions());
        let questions = self
            .questions
            .read(cx)
            .all()
            .iter()
            .filter(|q| holds(&q.name, typed))
            .map(|question| {
                let on_it = there.contains(&question.id);
                let what = What::Question(question.id);
                let id = question.id.unsigned_abs();
                let row = question_row(("put", id), &question.name, question.look.chart, palette)
                    .debug_selector(move || format!("put-{id}"))
                    .when(on_it, |d| {
                        d.text_color(rgb(palette.muted)).child(
                            div()
                                .flex_none()
                                .small()
                                .text_color(rgb(palette.muted))
                                .child("On it"),
                        )
                    })
                    .on_click(cx.listener(move |view, _, window, cx| view.add(what, window, cx)));
                // One already on it is only shown.
                if on_it {
                    row
                } else {
                    Self::held_by(row, what, cx)
                }
            });
        let word = |id: &'static str, which: Icon, label: &'static str, what: What| {
            let row = Self::put_row(id, which, label, palette)
                .on_click(cx.listener(move |view, _, window, cx| view.add(what, window, cx)));
            Self::held_by(row, what, cx)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(rgb(palette.tree_text))
            .child(
                div()
                    .flex_none()
                    .px(px(S2))
                    .pt(px(S2))
                    .pb(px(S1))
                    // An entity handle is a cheap reference.
                    .child(self.search.clone()),
            )
            .child(
                div()
                    .id("to-put-on")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(S2))
                    .child(list_heading("Drag one in, or press it", palette))
                    .children(questions)
                    .child(list_heading("Words", palette))
                    .child(word("put-heading", Icon::Heading, "Heading", What::Heading))
                    .child(word("put-text", Icon::Text, "Text", What::Text))
                    .child(list_heading("Pages", palette))
                    .child(
                        Self::put_row("put-tab", Icon::Plus, "Tab", palette)
                            .on_click(cx.listener(|view, _, window, cx| view.add_tab(window, cx))),
                    )
                    .child(list_heading("Or make one", palette))
                    .child(
                        Self::put_row("put-query", Icon::Code, "Write a query", palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DashboardsEvent::Write))),
                    )
                    .when(self.ai_on(cx), |d| {
                        d.child(
                            Self::put_row("put-ask", Icon::Chat, "Ask for it", palette).on_click(
                                cx.listener(|_, _, _, cx| cx.emit(DashboardsEvent::Ask(None))),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn put_row(
        id: &'static str,
        which: Icon,
        label: &'static str,
        palette: &Palette,
    ) -> gpui::Stateful<gpui::Div> {
        list_row(palette)
            .id(id)
            .debug_selector(move || id.to_owned())
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover_side)))
            .child(icon(which, ICON, palette.rail_ink))
            .child(label)
    }

    /// `element`, taken hold of as `what` once it is dragged.
    pub(super) fn held_by<E: StatefulInteractiveElement>(
        element: E,
        what: What,
        cx: &Context<Self>,
    ) -> E {
        let view = cx.weak_entity();
        element.on_drag(what, move |what, grip, _, cx| {
            view.update(cx, |view, cx| view.hold(*what, grip, cx))
                // The window closed meanwhile.
                .ok();
            cx.new(|_| Unseen)
        })
    }
}
