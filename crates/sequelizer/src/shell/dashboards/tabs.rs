//! A dashboard's pages: the strip under its name, where one is added,
//! named, moved and taken off, and where a tile is dropped to go there.
//! Only the page shown is read.

use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, IntoElement, ParentElement, Styled, Window,
    div, prelude::*, px, rgb,
};
use sequelizer_engine::dashboard::{Board, Tab, Tile};

use super::edit::{Named, Typing, What};
use super::{Dashboards, Open, Pop};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::shell::table::tab_of;
use crate::sideways::across;
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON_SMALL, PAGE, PAGE_TABS, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{icon, icon_button, menu_panel, menu_row, menu_rule, tip};
use crate::units;

impl Dashboards {
    // ---- Moving between them ----

    pub(super) fn show_tab(&mut self, tab: u32, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.tab() == tab {
            return;
        }
        open.page = tab;
        open.pop = None;
        if let Some(edit) = &mut open.edit {
            edit.picked = None;
        }
        self.scroll.set_offset(gpui::Point::default());
        self.read(cx);
        cx.notify();
    }

    /// Shows the page tile `id` is on.
    pub(super) fn show_tab_of(&mut self, id: u32, cx: &mut Context<Self>) {
        let on = |open: &Open| Some(open.board.tile(id)?.tab);
        if let Some(tab) = self.open.as_ref().and_then(on) {
            self.show_tab(tab, cx);
        }
    }

    /// The next page, or the one before; round at the ends. Returns whether
    /// there are any.
    pub(super) fn step_tab(&mut self, later: bool, cx: &mut Context<Self>) -> bool {
        let Some(open) = &self.open else {
            return false;
        };
        let (tabs, now) = (&open.board.tabs, open.tab());
        let mut there = tabs.iter().map(|tab| tab.id);
        let next = if later {
            there
                .by_ref()
                .find(|id| *id == now)
                .and_then(|_| there.next())
                .or_else(|| tabs.first().map(|tab| tab.id))
        } else {
            there
                .take_while(|id| *id != now)
                .last()
                .or_else(|| tabs.last().map(|tab| tab.id))
        };
        if let Some(next) = next {
            self.show_tab(next, cx);
        }
        next.is_some()
    }

    // ---- Changing them ----

    /// A page more, its name ready to be typed.
    pub(super) fn add_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut new = 0;
        self.change(
            |board| {
                let (board, id) = board.with_tab();
                new = id;
                board
            },
            None,
            cx,
        );
        self.show_tab(new, cx);
        self.name_tab(new, window, cx);
    }

    fn name_tab(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.pop = None;
        let Some(tab) = open.board.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        let Some(edit) = &mut open.edit else {
            return;
        };
        // Left empty, it stays as it was.
        let was: Box<str> = tab.name.clone();
        let field = cx.new(|cx| TextField::new("", cx).with_placeholder(was.to_string()));
        let events =
            cx.subscribe_in(
                &field,
                window,
                move |view, field, event, window, cx| match event {
                    FieldEvent::Changed => {
                        let typed = field.read(cx).text().trim().to_owned();
                        let name = if typed.is_empty() { &*was } else { &typed };
                        let named = |board: Board| board.tab_named(id, name);
                        view.change(named, Some(Typing::Tab(id)), cx);
                    }
                    FieldEvent::Submit => {
                        if let Some(edit) = view.edit_mut() {
                            edit.naming = None;
                        }
                        view.focus.focus(window, cx);
                        cx.notify();
                    }
                },
            );
        field.read(cx).focus_handle(cx).focus(window, cx);
        edit.naming = Some((Named::Tab(id), field, events));
        cx.notify();
    }

    fn take_tab_off(&mut self, id: u32, cx: &mut Context<Self>) {
        self.change(|board| board.without_tab(id), None, cx);
        self.pick(None, cx);
        // Another page is shown now.
        self.read(cx);
    }

    /// Something held was let go on a page's tab: it goes to that page.
    fn dropped_on_tab(
        &mut self,
        tab: u32,
        what: What,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = self.edit_mut() {
            edit.held = None;
        }
        match what {
            What::Tile(id) => self.send(id, tab, cx),
            What::Question(_) | What::Heading | What::Text => {
                self.show_tab(tab, cx);
                self.add(what, window, cx);
            }
            What::Corner(_) => {}
        }
        cx.notify();
    }

    /// Tile `id` goes to page `tab`, which is shown.
    fn send(&mut self, id: u32, tab: u32, cx: &mut Context<Self>) {
        self.change(|board| board.on_tab(id, tab), None, cx);
        self.show_tab(tab, cx);
        self.pick(Some(id), cx);
    }

    // ---- Drawing them ----

    pub(super) fn tab_strip(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if open.board.tabs.is_empty() {
            return None;
        }
        let tabs = open.board.tabs.iter();
        let tabs = tabs.map(|tab| self.tab(open, tab, window, palette, cx));
        let row = div()
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(PAGE))
            .children(tabs)
            .when(open.edit.is_some(), |d| {
                d.child(
                    icon_button("tab-add", Icon::Plus, palette.muted, palette)
                        .debug_selector(|| "tab-add".to_owned())
                        .tooltip(tip("Add a tab", None))
                        .on_click(cx.listener(|view, _, window, cx| view.add_tab(window, cx))),
                )
            });
        Some(
            div()
                .flex_none()
                .h(px(PAGE_TABS))
                .mx(px(PAGE))
                .mb(px(S3))
                .border_b_1()
                .border_color(rgb(palette.line))
                .body()
                .child(across("dashboard-tabs", row)),
        )
    }

    fn tab(
        &self,
        open: &Open,
        tab: &Tab,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = tab.id;
        let here = open.tab() == id;
        let edit = open.edit.as_deref();
        if let Some(field) = edit.and_then(|edit| match &edit.naming {
            Some((Named::Tab(named), field, _)) if *named == id => Some(field),
            _ => None,
        }) {
            return Self::name_box(field).into_any_element();
        }
        let name = tab.name.to_string();
        let button = tab_of(("tab", id), name, here, palette)
            .debug_selector(move || format!("tab-{id}"))
            .flex_none()
            .whitespace_nowrap();
        if edit.is_none() {
            return button
                .on_click(cx.listener(move |view, _, _, cx| view.show_tab(id, cx)))
                .into_any_element();
        }
        let over = palette.chip;
        let button = button
            .when(here, |d| {
                d.child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
            })
            .drag_over::<What>(move |s, _, _, _| s.bg(rgb(over)))
            .on_drop(cx.listener(move |view, what: &What, window, cx| {
                view.dropped_on_tab(id, *what, window, cx);
            }))
            // The one shown offers what can be done with it.
            .on_click(cx.listener(move |view, _, _, cx| {
                if here {
                    view.show_pop(Pop::Tab(id), cx);
                } else {
                    view.show_tab(id, cx);
                }
            }));
        div()
            .relative()
            .h_full()
            .child(button)
            .children(self.pop(
                |pop| matches!(pop, Pop::Tab(of) if *of == id),
                window,
                palette,
                cx,
            ))
            .into_any_element()
    }

    fn name_box(field: &Entity<TextField>) -> Div {
        // An entity handle is a cheap reference.
        div().w(px(160.)).child(field.clone())
    }

    pub(super) fn tab_menu(
        open: &Open,
        id: u32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tabs = &open.board.tabs;
        let first = tabs.first().is_some_and(|tab| tab.id == id);
        let last = tabs.last().is_some_and(|tab| tab.id == id);
        let tiles = u64::try_from(open.board.on(id).count()).unwrap_or(u64::MAX);
        let off = if tiles == 0 {
            "Take it off".to_owned()
        } else {
            format!("Take it off, with {}", units::count(tiles, "tile", "tiles"))
        };
        let moves = |label: &'static str, later: bool, can: bool| {
            let row = menu_row(label, label, None, can, palette)
                .debug_selector(move || format!("tab-later-{later}"));
            row.when(can, |row| {
                row.on_click(cx.listener(move |view, _, _, cx| {
                    view.close_pop(cx);
                    view.change(|board| board.tab_moved(id, later), None, cx);
                }))
            })
        };
        menu_panel(palette)
            .occlude()
            .mt(px(S1))
            .child(
                menu_row("tab-name", "Rename", None, true, palette)
                    .debug_selector(|| "tab-name".to_owned())
                    .on_click(
                        cx.listener(move |view, _, window, cx| view.name_tab(id, window, cx)),
                    ),
            )
            .child(moves("Move left", false, !first))
            .child(moves("Move right", true, !last))
            .child(menu_rule(palette))
            .child(
                menu_row("tab-off", off, None, true, palette)
                    .debug_selector(|| "tab-off".to_owned())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.close_pop(cx);
                        view.take_tab_off(id, cx);
                    })),
            )
            .into_any_element()
    }

    /// Which page a tile is on, to put it on another.
    pub(super) fn which_tab(
        open: &Open,
        tile: &Tile,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if open.board.tabs.is_empty() {
            return None;
        }
        let (id, on) = (tile.id, tile.tab);
        let rows = open.board.tabs.iter().map(|tab| {
            let to = tab.id;
            menu_row(("on-tab", to), tab.name.to_string(), None, true, palette)
                .debug_selector(move || format!("on-tab-{to}"))
                .when(to == on, |d| {
                    d.child(icon(Icon::Check, ICON_SMALL, palette.accent))
                })
                .on_click(cx.listener(move |view, _, _, cx| view.send(id, to, cx)))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(HAIR))
                .child(div().pb(px(S1)).medium().child("On the tab"))
                .child(div().mx(px(-S2)).children(rows)),
        )
    }

    /// The page called so, made where there is none, for the dev steps.
    pub(super) fn dev_tab(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let named = |open: &Open| {
            let mut tabs = open.board.tabs.iter();
            tabs.find(|tab| *tab.name == *name).map(|tab| tab.id)
        };
        if let Some(tab) = self.open.as_ref().and_then(named) {
            self.show_tab(tab, cx);
            return;
        }
        self.add_tab(window, cx);
        let new = self.open.as_ref().map_or(0, Open::tab);
        self.change(|board| board.tab_named(new, name), None, cx);
        if let Some(edit) = self.edit_mut() {
            edit.naming = None;
        }
    }
}
