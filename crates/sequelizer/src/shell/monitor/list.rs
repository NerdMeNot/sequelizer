//! Beside the rail: the server now, its sessions, and its copies.

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, prelude::*, px, rgb};

use super::{Monitor, Page};
use crate::assets::Icon;
use crate::shell::flat::{list_heading, list_row};
use crate::theme::Palette;
use crate::theme::size::{ICON, S2};
use crate::theme::ty::Type as _;
use crate::ui::icon;

impl Monitor {
    pub(super) fn sections(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let heading = self.place.as_ref().map_or_else(String::new, |place| {
            place.environment.as_ref().map_or_else(
                || place.database.to_string(),
                |on| format!("{} on {}", place.database, on.name),
            )
        });
        let row = |id: &'static str, which, said: &'static str, count: Option<String>, page| {
            let front = self.page == page;
            list_row(palette)
                .id(id)
                .debug_selector(move || id.to_owned())
                .cursor_pointer()
                .when(front, |d| d.bg(rgb(palette.selection)).medium())
                .when(!front, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
                .child(icon(which, ICON, palette.quiet_ink))
                .child(div().flex_1().child(said))
                .children(count.map(|count| {
                    div()
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(count)
                }))
                .on_click(cx.listener(move |view, _, _, cx| view.show(page, cx)))
        };
        let now = self.now();
        let sessions = now.map(|now| now.activity.total.to_string());
        let copies = now.map(|now| now.copies.len().to_string());
        div()
            .size_full()
            .px(px(S2))
            .child(list_heading(heading, palette))
            .child(row("monitor-now", Icon::Pulse, "Now", None, Page::Now))
            .child(row(
                "monitor-sessions",
                Icon::Chip,
                "Sessions",
                sessions,
                Page::Sessions,
            ))
            .child(row(
                "monitor-replicas",
                Icon::Database,
                "Replicas",
                copies,
                Page::Replicas,
            ))
            .into_any_element()
    }
}
