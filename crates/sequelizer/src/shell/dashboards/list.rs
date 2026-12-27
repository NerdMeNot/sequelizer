//! Beside the rail: the dashboards, always, and a new one.

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Render, Styled, Window, anchored,
    deferred, div, prelude::*, px, rgb,
};
use sequelizer_store::Dashboard;

use super::edit::What;
use super::made::OFFERED;
use super::side::SIDE;
use super::{Dashboards, Making};
use crate::assets::Icon;
use crate::shell::filters::holds;
use crate::shell::flat::{begin_row, list_empty, list_heading, list_row};
use crate::theme::Palette;
use crate::theme::size::{ICON, LIST, RAIL, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{backdrop, icon, menu_panel, menu_row, menu_rule};

/// The least width left for the tiles between the list and a panel.
const ROOM: f32 = 560.;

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

    /// The list beside the page; in a narrow window it gives the tiles its
    /// room while a panel is open at their other side.
    pub(super) fn beside(
        &self,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let sided = self.open.as_ref().is_some_and(|open| {
            let edit = open.edit.as_ref();
            open.adding.is_some() || edit.is_some_and(|edit| edit.side.is_open())
        });
        let left = f32::from(window.viewport_size().width) - RAIL - LIST - SIDE;
        (!sided || left >= ROOM).then(|| self.dashboards(window, palette, cx))
    }

    fn dashboards(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> AnyElement {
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
                .child(icon(Icon::Overview, ICON, palette.quiet_ink))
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
                    // An entity handle is a cheap reference.
                    .child(self.search.clone()),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .px(px(S2))
                    .child(
                        begin_row("dashboard-new", "New dashboard", palette)
                            .on_click(cx.listener(|view, _, _, cx| view.start(cx))),
                    )
                    .children(
                        matches!(self.making, Making::Picking)
                            .then(|| self.start_menu(window, palette, cx)),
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
                            "One made here is listed here.",
                            palette,
                        ))
                    }),
            )
            .into_any_element()
    }

    /// "New dashboard": what it starts from is picked first.
    fn start(&mut self, cx: &mut Context<Self>) {
        if !self.making.is_reading() && !self.must_finish(cx) {
            self.making = Making::Picking;
        }
        cx.notify();
    }

    /// A blank one, another like the one shown, or one made from a table.
    fn start_menu(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let close = |view: &mut Self, cx: &mut Context<Self>| {
            view.making = Making::No;
            cx.notify();
        };
        let shown = self.open.as_ref().filter(|open| open.id.is_some());
        let copy = shown.map(|open| {
            let words = format!("A copy of {}", open.board.name);
            menu_row("new-copy", words, None, true, palette)
                .debug_selector(|| "new-copy".to_owned())
                .on_click(cx.listener(move |view, _, _, cx| {
                    close(view, cx);
                    view.duplicate(cx);
                }))
        });
        let begins = self.questions.read(cx).begins(OFFERED, cx);
        let any = !begins.is_empty();
        let tables = begins.into_iter().enumerate().map(|(at, begin)| {
            let name = begin.table().table.to_string();
            menu_row(("new-from", at), name, None, true, palette)
                .debug_selector(move || format!("new-from-{at}"))
                .on_click(cx.listener(move |view, _, window, cx| {
                    close(view, cx);
                    view.make(&begin, window, cx);
                }))
        });
        let panel = menu_panel(palette)
            .occlude()
            .mt(px(S1))
            .child(
                menu_row("new-blank", "A blank one", None, true, palette)
                    .debug_selector(|| "new-blank".to_owned())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        close(view, cx);
                        view.start_new(None, window, cx);
                    })),
            )
            .children(copy)
            .when(any, |d| {
                d.child(menu_rule(palette))
                    .child(
                        div()
                            .px(px(S2))
                            .py(px(S1))
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("Made from a table"),
                    )
                    .children(tables)
            });
        div()
            .absolute()
            .top_full()
            .left(px(S2))
            .child(backdrop(window, cx, close))
            .child(deferred(anchored().snap_to_window().child(panel)).with_priority(1))
            .into_any_element()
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
