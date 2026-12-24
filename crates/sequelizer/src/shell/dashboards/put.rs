//! "Add to a dashboard": for an answer in a conversation, which is kept as
//! a question on the way. The window shows it over the page; on a
//! question's own page the same rows are a small panel.

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Stateful, Styled, Subscription, Window, div, prelude::*, px, rgb,
};
use sequelizer_store::Dashboard;

use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::shell::flat::list_row;
use crate::shell::questions::Close;
use crate::theme::size::{ICON, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, popover_shadow};
use crate::units;

pub(in crate::shell) fn tiles(dashboard: &Dashboard) -> String {
    let tiles = u64::try_from(dashboard.board.tiles.len()).unwrap_or(u64::MAX);
    units::count(tiles, "tile", "tiles")
}

/// A dashboard to pick, with `said` at its right.
pub(in crate::shell) fn board_row(
    dashboard: &Dashboard,
    said: String,
    palette: &Palette,
) -> Stateful<gpui::Div> {
    let id = dashboard.id;
    list_row(palette)
        .id(("put-on", id.unsigned_abs()))
        .debug_selector(move || format!("put-on-{id}"))
        .child(icon(Icon::Overview, ICON, palette.muted))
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
                .text_color(rgb(palette.muted))
                .child(said),
        )
}

/// The last row: one of its own.
pub(in crate::shell) fn new_row(palette: &Palette) -> Stateful<gpui::Div> {
    list_row(palette)
        .id("put-on-new")
        .debug_selector(|| "put-on-new".to_owned())
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover)))
        .child(icon(Icon::Plus, ICON, palette.muted))
        .child("New dashboard\u{2026}")
}

pub(in crate::shell) enum PutEvent {
    /// Keep it under this name, and put it on dashboard `on`, or a new one.
    Put {
        name: Box<str>,
        on: Option<i64>,
    },
    Closed,
}

pub(in crate::shell) struct PutSheet {
    focus: FocusHandle,
    /// As they were when it was opened, with what each says at its right.
    list: Vec<(Dashboard, String)>,
    /// None is a new one.
    picked: Option<i64>,
    /// None for an answer that is a question already.
    name: Option<(Entity<TextField>, Subscription)>,
}

impl EventEmitter<PutEvent> for PutSheet {}

impl Focusable for PutSheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl PutSheet {
    /// `list` holds each dashboard and whether the question is on it.
    pub(in crate::shell) fn new(
        list: Vec<(Dashboard, bool)>,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = name.map(|name| {
            let field = cx.new(|cx| TextField::new(name, cx).with_placeholder("Refunds per week"));
            let events = cx.subscribe(&field, |sheet: &mut Self, _, event: &FieldEvent, cx| {
                if let FieldEvent::Submit = event {
                    sheet.put(cx);
                }
                cx.notify();
            });
            (field, events)
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let picked = list.iter().find(|(_, on)| !on).map(|(d, _)| d.id);
        let list = list
            .into_iter()
            .map(|(dashboard, on)| {
                let said = if on {
                    "On it".to_owned()
                } else {
                    tiles(&dashboard)
                };
                (dashboard, said)
            })
            .collect();
        Self {
            focus,
            list,
            picked,
            name,
        }
    }

    fn named(&self, cx: &App) -> Option<Box<str>> {
        match &self.name {
            None => Some("".into()),
            Some((field, _)) => {
                let name = field.read(cx).text().trim();
                (!name.is_empty()).then(|| name.into())
            }
        }
    }

    fn put(&self, cx: &mut Context<Self>) {
        if let Some(name) = self.named(cx) {
            cx.emit(PutEvent::Put {
                name,
                on: self.picked,
            });
        }
    }
}

impl Render for PutSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let rows = self.list.iter().map(|(dashboard, said)| {
            let id = dashboard.id;
            let on = self.picked == Some(id);
            // The row's own words.
            board_row(dashboard, said.clone(), palette)
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(palette.chip)))
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                .on_click(cx.listener(move |sheet, _, _, cx| {
                    sheet.picked = Some(id);
                    cx.notify();
                }))
        });
        let onto = self
            .picked
            .and_then(|id| self.list.iter().find(|(d, _)| d.id == id))
            .map_or_else(
                || SharedString::from("Add to a new one"),
                |(d, _)| format!("Add to {}", d.board.name).into(),
            );
        div()
            .key_context("Questions")
            .track_focus(&self.focus)
            .debug_selector(|| "put-sheet".to_owned())
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(PutEvent::Closed)))
            .w(px(340.))
            .p(px(S3))
            .flex()
            .flex_col()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .shadow(popover_shadow(palette))
            .child(
                div()
                    .px(px(S2))
                    .pb(px(S2))
                    .semibold()
                    .child("Add to a dashboard"),
            )
            .child(
                div()
                    .id("put-boards")
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                new_row(palette)
                    .when(self.picked.is_none(), |d| d.bg(rgb(palette.chip)))
                    .on_click(cx.listener(|sheet, _, _, cx| {
                        sheet.picked = None;
                        cx.notify();
                    })),
            )
            .children(self.name.as_ref().map(|(field, _)| {
                div()
                    .mt(px(S2))
                    .pt(px(S3))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("Saved as the question"),
                    )
                    // An entity handle is a cheap reference.
                    .child(field.clone())
            }))
            .child(
                div()
                    .pt(px(S4))
                    .flex()
                    .justify_end()
                    .gap(px(S2))
                    .child(
                        Button::new("put-cancel", "Cancel")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PutEvent::Closed))),
                    )
                    .child(
                        Button::new("put-add", onto)
                            .kind(Kind::Primary)
                            .disabled(self.named(cx).is_none())
                            .render(palette)
                            .debug_selector(|| "put-add".to_owned())
                            .on_click(cx.listener(|sheet, _, _, cx| sheet.put(cx))),
                    ),
            )
    }
}
