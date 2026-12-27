//! What only a lake has. In the rail where a server has Optimise: Lake, a
//! full page with every change made to it (a table can be read as it was
//! at any of them, and put back), what would tidy it up, and how the
//! catalog that lists it is doing. On a table's page: the same changes for that table, and the files it is in. All of
//! it is read from the lake's catalog, and nothing here changes the lake:
//! what would is SQL, opened in Query for the person to run.

mod changes;
mod dev;
mod files;
mod listed;
mod upkeep;
pub(super) mod window;

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, div, prelude::*, px, rgb,
};

pub(super) use changes::Changes;
pub(super) use files::TableFiles;
use listed::Listed;
use sequelizer_engine::trouble::Trouble;
use sequelizer_store::SavedConnection;
use upkeep::Tidying;

use super::flat::{list_heading, list_row};
use crate::assets::Icon;
use crate::db::Connection;
use crate::theme::size::{ICON, LIST, S2};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{dot, icon};

/// What the window does for the lake's pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LakeEvent {
    /// This SQL in a new query tab, unrun.
    Sql(String),
    Open {
        schema: Box<str>,
        name: Box<str>,
    },
    Upkeep,
    /// What was just read of the catalog's server.
    Watched(Trouble),
    /// The catalog's server, on a connection of its own.
    CatalogServer,
}

/// Which page is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    #[default]
    Changes,
    Upkeep,
    Catalog,
}

pub(super) struct LakePages {
    focus: FocusHandle,
    list_open: bool,
    /// What the window is on, for the heading: "shop on staging".
    place: SharedString,
    page: Page,
    changes: Entity<Changes>,
    tidying: Entity<Tidying>,
    pub(super) listed: Entity<Listed>,
    /// The catalog's server needs a person.
    trouble: bool,
    connected: bool,
    dev: Vec<String>,
    _events: [Subscription; 3],
}

impl EventEmitter<LakeEvent> for LakePages {}

impl Focusable for LakePages {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl LakePages {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let changes = cx.new(|_| Changes::new(None));
        let tidying = cx.new(|_| Tidying::default());
        let listed = cx.new(|_| Listed::default());
        // Passed on as they are: the events' own copies.
        let events = [
            cx.subscribe(&changes, |_, _, event: &LakeEvent, cx| {
                cx.emit(event.clone());
            }),
            cx.subscribe(&tidying, |_, _, event: &LakeEvent, cx| {
                cx.emit(event.clone());
            }),
            cx.subscribe(&listed, |view, _, event: &LakeEvent, cx| {
                if *event == LakeEvent::Upkeep {
                    view.show(Page::Upkeep, cx);
                } else {
                    cx.emit(event.clone());
                }
            }),
        ];
        Self {
            focus: cx.focus_handle(),
            list_open: true,
            place: SharedString::default(),
            page: Page::default(),
            changes,
            tidying,
            listed,
            trouble: false,
            connected: false,
            dev: dev::steps(),
            _events: events,
        }
    }

    /// Whether there is something to show yet.
    pub(super) fn is_read(&self, cx: &App) -> bool {
        !self.connected
            || match self.page {
                Page::Changes => self.changes.read(cx).is_read(),
                Page::Upkeep => self.tidying.read(cx).is_read(),
                Page::Catalog => self.listed.read(cx).is_read(),
            }
    }

    /// The window is on this lake: what was read of another goes.
    pub(super) fn set_place(
        &mut self,
        place: SharedString,
        connection: &Connection,
        saved: Option<&SavedConnection>,
        cx: &mut Context<Self>,
    ) {
        let listed = saved.and_then(listed::Where::of);
        self.listed
            .update(cx, |view, _| view.set(connection, listed));
        self.place = place;
        self.connected = true;
        self.changes.update(cx, |view, _| view.set(connection));
        self.tidying.update(cx, |view, _| view.set(connection));
        cx.notify();
    }

    /// Opened: read again, what is shown staying until it comes.
    pub(super) fn look(&self, cx: &mut Context<Self>) {
        match self.page {
            Page::Changes => self.changes.update(cx, Changes::read_again),
            Page::Upkeep => self.tidying.update(cx, Tidying::read_again),
            Page::Catalog => self.listed.update(cx, Listed::read_again),
        }
    }

    /// Whether the catalog's server needs a person: a dot leads to it.
    pub(super) fn set_trouble(&mut self, trouble: bool, cx: &mut Context<Self>) {
        if self.trouble != trouble {
            self.trouble = trouble;
            cx.notify();
        }
    }

    pub(super) fn set_list(&mut self, open: bool, cx: &mut Context<Self>) {
        self.list_open = open;
        cx.notify();
    }

    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.look(cx);
        cx.notify();
    }

    fn sections(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let row = |id: &'static str, which, said: &'static str, page| {
            let front = self.page == page;
            list_row(palette)
                .id(id)
                .debug_selector(move || id.to_owned())
                .cursor_pointer()
                .when(front, |d| d.bg(rgb(palette.selection)).medium())
                .when(!front, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
                .child(icon(which, ICON, palette.quiet_ink))
                .child(div().flex_1().child(said))
                .on_click(cx.listener(move |view, _, _, cx| view.show(page, cx)))
        };
        div()
            .size_full()
            .px(px(S2))
            // A cheap reference to the text.
            .child(list_heading(self.place.clone(), palette))
            .child(row("lake-changes", Icon::History, "Changes", Page::Changes))
            .child(row("lake-upkeep", Icon::Stack, "Upkeep", Page::Upkeep))
            .child(
                row("lake-catalog", Icon::Database, "Catalog", Page::Catalog)
                    .children(self.trouble.then(|| dot(palette.amber, 8.))),
            )
    }
}

impl Render for LakePages {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.dev_step(window, cx);
        let palette = theme::palette(cx);
        let page = match self.page {
            // Entity handles are cheap references.
            Page::Changes => self.changes.clone().into_any_element(),
            Page::Upkeep => self.tidying.clone().into_any_element(),
            Page::Catalog => self.listed.clone().into_any_element(),
        };
        div()
            .track_focus(&self.focus)
            .key_context("Lake")
            .size_full()
            .flex()
            .when(self.list_open, |d| {
                d.child(
                    div()
                        .w(px(LIST))
                        .flex_none()
                        .h_full()
                        .bg(rgb(palette.tree))
                        .border_r_1()
                        .border_color(rgb(palette.line))
                        .child(self.sections(palette, cx)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(rgb(palette.work))
                    .text_color(rgb(palette.work_text))
                    .child(page),
            )
    }
}
