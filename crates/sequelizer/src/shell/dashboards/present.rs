//! What is done with a whole dashboard besides changing it: every answer
//! over time by the same stretch, the page alone on the screen, read again
//! every so often while it is looked at, and another like it.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::dashboard::Board;
use sequelizer_engine::question::{Step, called};
use sequelizer_sql::behind::Behind;

use super::page::pill;
use super::{Dashboards, Open, Pop};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{ICON_SMALL, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::{icon, icon_button, menu_panel, menu_row, menu_rule, tip};

/// How often it can be read again, in minutes.
const EVERY: [u32; 4] = [1, 5, 15, 60];
/// The stretches answers can be gathered by. Hours are one chart's
/// business, on its question's page.
const BY: [Step; 5] = [
    Step::Day,
    Step::Week,
    Step::Month,
    Step::Quarter,
    Step::Year,
];

/// Whether the dashboard is alone on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Full {
    No,
    /// Asked for; the Mac takes a moment to get there.
    Going,
    Yes,
    /// Alone in its window, for screenshots.
    InWindow,
}

/// "every 5 minutes".
pub(super) fn said(minutes: u32) -> String {
    match minutes {
        1 => "every minute".to_owned(),
        60 => "every hour".to_owned(),
        _ => format!("every {minutes} minutes"),
    }
}

impl Dashboards {
    // ---- The whole screen ----

    pub(in crate::shell) fn is_full(&self) -> bool {
        self.full != Full::No && self.open.is_some() && !self.editing()
    }

    fn go_full(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Already there, the page only takes the rest of the window.
        self.full = if window.is_fullscreen() {
            Full::Yes
        } else {
            window.toggle_fullscreen();
            Full::Going
        };
        cx.notify();
    }

    pub(super) fn leave_full(&mut self, window: &Window) {
        if self.full != Full::No && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        self.full = Full::No;
    }

    /// The Mac's own way out of the full screen brings the rest back too.
    pub(super) fn settle_full(&mut self, window: &Window, cx: &mut Context<Self>) {
        match (self.full, window.is_fullscreen()) {
            (Full::Going, true) => self.full = Full::Yes,
            (Full::Yes, false) => {
                self.full = Full::No;
                // The window around it is drawn already.
                cx.defer_in(window, |_, _, cx| cx.notify());
            }
            _ => {}
        }
    }

    // ---- By the same stretch of time ----

    pub(super) fn gather_by(&mut self, by: Option<Step>, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.by = by;
            open.pop = None;
        }
        self.read(cx);
        cx.notify();
    }

    /// Whether any answer on it is gathered by a stretch of time.
    fn is_over_time(&self, open: &Open) -> bool {
        let shown = open.board.tiles.iter().filter_map(|tile| tile.shown());
        let mut asks = shown.filter_map(|shown| self.asks_of(shown.question));
        asks.any(|asks| {
            Behind::of(self.source.dialect, &asks.sql)
                .is_some_and(|behind| (0..behind.shown.len()).any(|at| behind.step(at).is_some()))
        })
    }

    pub(super) fn by_pill(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if !self.is_over_time(open) {
            return None;
        }
        let now = open
            .by
            .map_or_else(|| "As each is".to_owned(), |step| called(step.word()));
        Some(
            div()
                .relative()
                .child(
                    pill("dashboard-by".into(), palette)
                        .debug_selector(|| "dashboard-by".to_owned())
                        .child(div().text_color(rgb(palette.muted)).child("By"))
                        .child(div().medium().child(now))
                        .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
                        .on_click(cx.listener(|view, _, _, cx| view.show_pop(Pop::By, cx))),
                )
                .children(self.pop(|pop| matches!(pop, Pop::By), window, palette, cx)),
        )
    }

    pub(super) fn show_pop(&mut self, pop: Pop, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.pop = Some(pop);
        }
        cx.notify();
    }

    pub(super) fn by_menu(open: &Open, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let each = std::iter::once(None).chain(BY.into_iter().map(Some));
        menu_panel(palette)
            .occlude()
            .mt(px(S1))
            .children(each.map(|by| {
                let said = by.map_or_else(|| "As each is".to_owned(), |step| called(step.word()));
                let word = by.map_or("own", Step::word);
                menu_row(word, said, None, true, palette)
                    .debug_selector(move || format!("by-{word}"))
                    .when(open.by == by, |d| {
                        d.child(icon(Icon::Check, ICON_SMALL, palette.accent))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| view.gather_by(by, cx)))
            }))
            .into_any_element()
    }

    // ---- Read again by itself ----

    /// Reads it again every `minutes` from now on, or not any more; only
    /// while it is looked at, and never while it is being changed.
    pub(super) fn read_every(&mut self, minutes: Option<u32>, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let id = open.id;
        open.pop = None;
        open.every = minutes.map(|minutes| {
            let wait = Duration::from_secs(u64::from(minutes) * 60);
            let task = cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor().timer(wait).await;
                    let on = view.update(cx, |view, cx| {
                        let here = view.open.as_ref().is_some_and(|open| open.id == id);
                        let idle = view
                            .open
                            .as_ref()
                            .is_some_and(|open| open.reading.is_none());
                        if here && idle && !view.editing() && view.drawn.take().is_some() {
                            view.refresh(cx);
                        }
                    });
                    if on.is_err() {
                        // The window closed meanwhile.
                        return;
                    }
                }
            });
            (minutes, task)
        });
        cx.notify();
    }

    // ---- What can be done with it ----

    pub(super) fn more_button(
        &self,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .relative()
            .child(
                icon_button("dashboard-more", Icon::More, palette.muted, palette)
                    .debug_selector(|| "dashboard-more".to_owned())
                    .tooltip(tip("More", None))
                    .on_click(cx.listener(|view, _, _, cx| view.show_pop(Pop::More, cx))),
            )
            .children(self.pop(|pop| matches!(pop, Pop::More), window, palette, cx))
    }

    pub(super) fn more_menu(open: &Open, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let every = open.every.as_ref().map(|(minutes, _)| *minutes);
        let rate = |minutes: Option<u32>| {
            let words = minutes.map_or_else(
                || "Only when you refresh".to_owned(),
                |minutes| called(&said(minutes)),
            );
            let id = minutes.unwrap_or_default();
            menu_row(("every", id), words, None, true, palette)
                .debug_selector(move || format!("every-{id}"))
                .when(every == minutes, |d| {
                    d.child(icon(Icon::Check, ICON_SMALL, palette.accent))
                })
                .on_click(cx.listener(move |view, _, _, cx| view.read_every(minutes, cx)))
        };
        let close = |view: &mut Self| {
            if let Some(open) = &mut view.open {
                open.pop = None;
            }
        };
        menu_panel(palette)
            .occlude()
            .mt(px(S1))
            .child(
                menu_row("dashboard-full", "Full screen", None, true, palette)
                    .debug_selector(|| "dashboard-full".to_owned())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        close(view);
                        view.go_full(window, cx);
                    })),
            )
            .child(
                menu_row(
                    "dashboard-twin",
                    "Duplicate",
                    None,
                    open.id.is_some(),
                    palette,
                )
                .debug_selector(|| "dashboard-twin".to_owned())
                .on_click(cx.listener(move |view, _, _, cx| {
                    close(view);
                    view.duplicate(cx);
                })),
            )
            .child(menu_rule(palette))
            .child(
                div()
                    .px(px(S2))
                    .py(px(S1))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Read again"),
            )
            .child(rate(None))
            .children(EVERY.map(|minutes| rate(Some(minutes))))
            .child(menu_rule(palette))
            .child(
                menu_row(
                    "dashboard-gone",
                    "Delete\u{2026}",
                    None,
                    open.id.is_some(),
                    palette,
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    close(view);
                    if let Some(id) = view.shown() {
                        view.ask_forget(id, window, cx);
                    }
                })),
            )
            .into_any_element()
    }

    /// Another like it, shown; the questions on both are the same ones.
    pub(super) fn duplicate(&self, cx: &Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let taken = |tried: &str| self.list.iter().any(|d| *d.board.name == *tried);
        let name = (2..1_000)
            .map(|n| format!("{} {n}", open.board.name))
            .find(|name| !taken(name))
            .unwrap_or_else(|| open.board.name.to_string());
        let twin = Board {
            name: name.into(),
            ..open.board.clone() // the store's own copy
        };
        self.keep(
            move |store, scope| store.add_dashboard(scope, &twin),
            |view, done, cx| match done {
                Ok(id) => view.show(id, cx),
                Err(reason) => view.trouble(reason),
            },
            cx,
        );
    }
}
