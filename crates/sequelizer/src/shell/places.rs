//! The title bar's place: the database this window holds and its
//! environment, pressed for every saved database with its environments.
//! One pressed opens in its own window, or brings that window forward;
//! under them all connections and a new one. Moving to another database
//! never needs the Connections page.

use gpui::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, anchored,
    deferred, div, prelude::FluentBuilder as _, px, relative, rgb,
};
use sequelizer_store::SavedConnection;

use super::Shell;
use crate::assets::Icon;
use crate::connect::{Ask, engine_mark};
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON, ICON_SMALL, RADIUS, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::{backdrop, dot, environment_mark, icon, icon_button, menu_panel, menu_rule, tip};
use crate::windows::{self, Place, Then};

/// The menu's width.
const MENU: f32 = 300.;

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

    /// Goes to `id` in this window, or in another where the person asked;
    /// one that has a window is brought forward.
    fn go_to_saved(&mut self, id: i64, place: Place, cx: &mut Context<Self>) {
        self.places.open = false;
        cx.notify();
        if self.saved.as_ref().is_some_and(|s| s.id == id) {
            return;
        }
        cx.defer(move |cx| windows::open_saved(id, Then::AsLeft, place, cx));
    }

    /// What the window holds: the database's name, its environment, and
    /// the server's own name for it where that says something more.
    pub(super) fn place(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> Div {
        let name = self.connection_name();
        // On another database of the same server than the one saved.
        let elsewhere = self.link.connection().and_then(|connection| {
            let here = connection.database();
            let saved = self.saved.as_ref()?;
            (*saved.database != *here).then(|| SharedString::from(format!("/ {here}")))
        });
        let place = div()
            .id("switch-connection")
            .debug_selector(|| "switch-connection".to_owned())
            .h(px(28.))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(S2))
            .rounded(px(RADIUS))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.bar_hover)))
            .when(self.places.open, |d| d.bg(rgb(palette.bar_hover)))
            .when(!self.places.open, |d| {
                d.tooltip(tip("Go to another database or environment", None))
            })
            .child(div().body().medium().child(name))
            .children(elsewhere.map(|text| div().text_color(rgb(palette.muted)).child(text)))
            .children(self.environment().map(|e| {
                // The one thing that says where a write would land.
                environment_mark(
                    e.name.to_string(),
                    palette.hue(e.hue),
                    e.is_protected(),
                    palette,
                )
            }))
            .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
            .on_click(cx.listener(|shell, _, _, cx| shell.toggle_places(cx)));
        div()
            .relative()
            .flex_none()
            .child(place)
            .when(self.places.open, |d| {
                d.child(self.places_menu(palette, cx))
                    .child(backdrop(window, cx, |shell, cx| {
                        shell.places.open = false;
                        cx.notify();
                    }))
            })
    }

    /// The menu, in the middle under the name.
    fn places_menu(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let here = self.saved.as_ref().map(|s| s.id);
        let open = windows::open_ids(cx);
        let databases = self
            .places
            .saved
            .chunk_by(|a, b| a.group.id == b.group.id)
            .map(|members| database(members, here, &open, palette, cx));
        let several = self.siblings.len() > 1;
        let panel = menu_panel(palette)
            .id("places-menu")
            .w(px(MENU))
            .max_h(px(560.))
            .overflow_y_scroll()
            .p(px(S2))
            .occlude()
            .children(databases)
            .when(!self.places.saved.is_empty(), |d| {
                d.child(menu_rule(palette))
            })
            .when(several, |d| {
                d.child(
                    foot(
                        "places-compare",
                        Icon::Scales,
                        "Compare environments",
                        palette,
                    )
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.places.open = false;
                        shell.open_database(window, cx);
                    })),
                )
            })
            .child(
                foot("places-all", Icon::Database, "All connections", palette)
                    .child(div().caption().text_color(rgb(palette.muted)).child("⇧⌘H"))
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.places.open = false;
                        Self::show_launcher(Ask::List, cx);
                    })),
            )
            .child(
                foot("places-new", Icon::Plus, "New connection…", palette).on_click(cx.listener(
                    |shell, _, _, cx| {
                        shell.places.open = false;
                        Self::show_launcher(Ask::New(None), cx);
                    },
                )),
            );
        div()
            .absolute()
            .top_full()
            .left(relative(0.5))
            .ml(px(-MENU / 2.))
            .mt(px(S1))
            .child(deferred(anchored().child(panel)).with_priority(1))
            .into_any_element()
    }
}

/// A line under the databases: its mark and what it does, as tall as an
/// environment's.
fn foot(id: &'static str, mark: Icon, does: &'static str, palette: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(32.))
        .flex_none()
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .rounded(px(RADIUS))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover)))
        .child(icon(mark, ICON, palette.muted))
        .child(div().flex_1().child(does))
}

/// One database: its name, then a row for each of its environments.
fn database(
    members: &[SavedConnection],
    here: Option<i64>,
    open: &[i64],
    palette: &Palette,
    cx: &Context<Shell>,
) -> Div {
    let named = members.first().map(|first| {
        div()
            .h(px(34.))
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S2))
            .semibold()
            .child(engine_mark(first.engine, 20., palette))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(first.group.name.to_string()),
            )
    });
    div()
        .flex()
        .flex_col()
        .gap(px(HAIR))
        .children(named)
        .children(
            members
                .iter()
                .map(|member| environment(member, here, open, palette, cx)),
        )
}

/// An environment's row: its colour and name, and whether it is this
/// window or another one open.
fn environment(
    member: &SavedConnection,
    here: Option<i64>,
    open: &[i64],
    palette: &Palette,
    cx: &Context<Shell>,
) -> impl IntoElement {
    let id = member.id;
    let on = here == Some(id);
    let said = if on {
        "Here"
    } else if open.contains(&id) {
        "Open"
    } else {
        ""
    };
    let group = SharedString::from(format!("place-{id}"));
    div()
        .id(("place", u64::try_from(id).unwrap_or_default()))
        .debug_selector(move || format!("place-{id}"))
        // A cheap reference to the text.
        .group(group.clone())
        .h(px(32.))
        .flex_none()
        // In line with the database's name, past its mark.
        .pl(px(S2 + 20. + S2))
        .pr(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .rounded(px(RADIUS))
        .cursor_pointer()
        .map(|row| {
            if on {
                row.bg(rgb(palette.selection))
            } else {
                row.hover(|s| s.bg(rgb(palette.hover)))
            }
        })
        .child(dot(palette.hue(member.environment.hue), 8.))
        .child(member.environment.name.to_string())
        .children(member.apart.as_ref().map(|apart| {
            div()
                .small()
                .min_w_0()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(apart.to_string())
        }))
        .when(member.replica, |row| {
            row.child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("replica"),
            )
        })
        .child(div().flex_1())
        .child(div().caption().text_color(rgb(palette.muted)).child(said))
        .when(said.is_empty(), |row| {
            row.child(
                icon_button(
                    ("place-new", u64::try_from(id).unwrap_or_default()),
                    Icon::Out,
                    palette.muted,
                    palette,
                )
                .debug_selector(move || format!("place-new-{id}"))
                .invisible()
                .group_hover(group, gpui::Styled::visible)
                .tooltip(tip("Open in a new window", Some("⌘ click")))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    cx.stop_propagation();
                    shell.go_to_saved(id, Place::New, cx);
                })),
            )
        })
        .on_click(cx.listener(move |shell, event, _, cx| {
            shell.go_to_saved(id, Place::pressed(event), cx);
        }))
}
