//! The title bar's connection menu: every saved database with its
//! environments as pills, one pressed to open it in its own window (or
//! bring that window forward); then Home, a new connection, and Close
//! window, which closes this connection. Moving to another database never
//! needs Home.

use gpui::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, anchored, deferred, div,
    prelude::FluentBuilder as _, px, rgb,
};
use sequelizer_store::SavedConnection;

use super::Shell;
use crate::connect::Ask;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::{dot, menu_panel, menu_row, menu_rule};
use crate::windows;

/// The menu's state: open or not, and the saved connections it lists,
/// read from the store each time it opens.
#[derive(Debug, Default)]
pub(super) struct Places {
    pub(super) open: bool,
    /// Every saved connection, by database, each database's in pipeline
    /// order.
    saved: Vec<SavedConnection>,
}

impl Shell {
    /// Opens or closes the menu; opening reads the saved connections.
    pub(super) fn toggle_places(&mut self, cx: &mut Context<Self>) {
        self.places.open = !self.places.open;
        cx.notify();
        if !self.places.open {
            return;
        }
        let Some(local) = cx.try_global::<Local>() else {
            return;
        };
        let reading = local.ask(|store| {
            let order = store.environments()?;
            let at = |id: i64| order.iter().position(|e| e.id == id).unwrap_or(usize::MAX);
            let mut saved = store.connections()?;
            saved.sort_by(|a, b| {
                a.group
                    .name
                    .to_lowercase()
                    .cmp(&b.group.name.to_lowercase())
                    .then(a.group.id.cmp(&b.group.id))
                    .then(at(a.environment.id).cmp(&at(b.environment.id)))
                    .then(a.replica.cmp(&b.replica))
            });
            Ok::<_, sequelizer_store::Error>(saved)
        });
        cx.spawn(async move |shell, cx| {
            if let Some(Ok(saved)) = reading.await {
                shell
                    .update(cx, |shell, cx| {
                        shell.places.saved = saved;
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// Opens `id`'s workspace in this window, or shows it if it is open.
    fn go_to_saved(&mut self, id: i64, cx: &mut Context<Self>) {
        self.places.open = false;
        cx.notify();
        if self.saved.as_ref().is_some_and(|s| s.id == id) {
            return;
        }
        let Some(saved) = self.places.saved.iter().find(|s| s.id == id) else {
            return;
        };
        // The workspace keeps its own copy of the settings.
        let saved = saved.clone();
        cx.defer(move |cx| windows::open_saved(saved, None, cx));
    }

    /// The menu, under the title bar's connection name.
    pub(super) fn places_menu(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let here = self.saved.as_ref().map(|s| s.id);
        let databases = self
            .places
            .saved
            .chunk_by(|a, b| a.group.id == b.group.id)
            .map(|members| database_row(members, here, palette, cx));
        let panel = menu_panel(palette)
            .id("places-menu")
            .min_w(px(360.))
            .max_w(px(520.))
            .occlude()
            .on_mouse_down_out(cx.listener(|shell, _, _, cx| {
                shell.places.open = false;
                cx.notify();
            }))
            .child(
                div()
                    .px(px(S2))
                    .py(px(S1))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Databases"),
            )
            .children(databases)
            .child(menu_rule(palette))
            .child(
                menu_row("places-all", "Connections", Some("⇧⌘H"), true, palette).on_click(
                    cx.listener(|shell, _, _, cx| {
                        shell.places.open = false;
                        Self::show_launcher(Ask::List, cx);
                    }),
                ),
            )
            .child(
                menu_row("places-new", "New connection…", None, true, palette).on_click(
                    cx.listener(|shell, _, _, cx| {
                        shell.places.open = false;
                        Self::show_launcher(Ask::New(None), cx);
                    }),
                ),
            )
            .child(menu_rule(palette))
            .child(
                menu_row(
                    "places-disconnect",
                    "Close window",
                    Some("⇧⌘W"),
                    true,
                    palette,
                )
                .on_click(cx.listener(|shell, _, window, cx| {
                    shell.places.open = false;
                    shell.close_window(window, cx);
                })),
            );
        div()
            .absolute()
            .top_full()
            .left_0()
            .child(deferred(anchored().child(panel)))
            .into_any_element()
    }
}

/// One database: its name, then a pill per environment, the one open here
/// filled.
fn database_row(
    members: &[SavedConnection],
    here: Option<i64>,
    palette: &Palette,
    cx: &Context<Shell>,
) -> AnyElement {
    let name = members.first().map_or_default(|m| m.group.name.to_string());
    div()
        .flex()
        .items_center()
        .gap(px(S2))
        .px(px(S2))
        .py(px(4.))
        .child(
            div()
                .w(px(140.))
                .flex_none()
                .semibold()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(name),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .children(members.iter().map(|m| pill(m, here, palette, cx))),
        )
        .into_any_element()
}

/// An environment's pill: pressed, it opens that environment in its own
/// window, or brings that window forward.
fn pill(
    member: &SavedConnection,
    here: Option<i64>,
    palette: &Palette,
    cx: &Context<Shell>,
) -> Div {
    let id = member.id;
    let on = here == Some(id);
    let color = palette.hue(member.environment.hue);
    let label = if member.replica {
        format!("{} replica", member.environment.name)
    } else {
        member.environment.name.to_string()
    };
    div().child(
        div()
            .id(("place", u64::try_from(id).unwrap_or_default()))
            .h(px(22.))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(RADIUS))
            .border_1()
            .small()
            .cursor_pointer()
            .when(on, |d| {
                d.border_color(rgb(color)).text_color(rgb(color)).semibold()
            })
            .when(!on, |d| {
                d.border_color(rgb(palette.border))
                    .hover(|s| s.bg(rgb(palette.hover)))
            })
            .child(dot(color, 6.))
            .child(label)
            .on_click(cx.listener(move |shell, _, _, cx| shell.go_to_saved(id, cx))),
    )
}
