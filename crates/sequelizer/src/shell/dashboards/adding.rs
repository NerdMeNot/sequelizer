//! Putting questions on the dashboard on its page: the panel beside it
//! that lists them. A question pressed is on the board at once and kept,
//! with no editing to start or end; while the dashboard is being changed
//! the same press is one more change. What was put on is scrolled to and
//! ringed for a moment.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, IntoElement, ParentElement, Stateful, Styled,
    Subscription, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::dashboard::Board;

use super::edit::What;
use super::errand::MadeFor;
use super::grid::{down, tall};
use super::side::question_row;
use super::{Dashboards, DashboardsEvent};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::shell::filters::holds;
use crate::shell::flat::{list_heading, list_row};
use crate::theme::Palette;
use crate::theme::size::{ICON, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, icon_button, tip};

/// How long what was put on stays ringed.
const RINGED: Duration = Duration::from_secs(3);

/// The questions beside the board, to be put on it.
pub(super) struct Adding {
    find: Entity<TextField>,
    /// Those put on since it was opened, each with its tile: they can be
    /// taken back where they were pressed.
    put: Vec<(i64, u32)>,
    _events: Subscription,
}

impl Dashboards {
    /// "Add": the panel opens, or closes when it is what is shown.
    pub(super) fn toggle_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_shown = self.open.as_ref().is_some_and(|open| {
            let sided = open.edit.as_ref().is_some_and(|edit| edit.side.is_open());
            open.adding.is_some() && !sided
        });
        if is_shown {
            self.close_adding(window, cx);
        } else {
            self.open_adding(window, cx);
        }
    }

    pub(super) fn open_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let find = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Search questions")
        });
        let events = cx.subscribe_in(&find, window, |view, _, event, window, cx| {
            if let FieldEvent::Submit = event {
                // The first found that isn't on it yet.
                let there = view
                    .open
                    .as_ref()
                    .map_or_default(|open| open.board.questions());
                let first = view.to_put(cx).find(|id| !there.contains(id));
                if let Some(id) = first {
                    view.put_question(id, window, cx);
                }
            }
            cx.notify();
        });
        let Some(open) = &mut self.open else {
            return;
        };
        open.pop = None;
        if let Some(edit) = &mut open.edit {
            edit.side = super::side::Side::None;
        }
        find.read(cx).focus_handle(cx).focus(window, cx);
        open.adding = Some(Adding {
            find,
            put: Vec::new(),
            _events: events,
        });
        cx.notify();
    }

    /// Closes the panel; returns whether it was open.
    pub(super) fn close_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let was = self.open.as_mut().and_then(|open| open.adding.take());
        if was.is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
        was.is_some()
    }

    /// A press in the panel leaves the keyboard in its search.
    fn go_on_finding(&self, window: &mut Window, cx: &mut Context<Self>) {
        let adding = self.open.as_ref().and_then(|open| open.adding.as_ref());
        if let Some(adding) = adding {
            adding.find.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    /// The questions the panel's search finds.
    fn to_put<'a>(&'a self, cx: &'a gpui::App) -> impl Iterator<Item = i64> + 'a {
        let adding = self.open.as_ref().and_then(|open| open.adding.as_ref());
        let typed = adding.map_or("", |adding| adding.find.read(cx).text().trim());
        let all = self.questions.read(cx).all().iter();
        all.filter(move |q| holds(&q.name, typed)).map(|q| q.id)
    }

    /// Puts question `id` on the board shown, or shows where it is on it.
    pub(super) fn put_question(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing() {
            self.add(What::Question(id), window, cx);
            return;
        }
        let Some(open) = &self.open else {
            return;
        };
        if let Some(tile) = open.board.tile_of(id) {
            self.show_landed(tile, cx);
            return;
        }
        // The board's own copy, with one tile more.
        let next = self.with_by(open.board.clone(), open.tab(), id, None, cx);
        let tile = next.tile_of(id);
        self.save_shown(next, true, cx);
        let adding = self.open.as_mut().and_then(|open| open.adding.as_mut());
        if let (Some(adding), Some(tile)) = (adding, tile) {
            adding.put.push((id, tile));
        }
        if let Some(tile) = tile {
            self.show_landed(tile, cx);
        }
    }

    /// A question that isn't there yet, asked for or written, for the
    /// dashboard shown: its answer leads back here.
    pub(super) fn make_one(&self, ask: bool, cx: &mut Context<Self>) {
        let made_for = MadeFor(self.shown());
        cx.emit(if ask {
            DashboardsEvent::AskFor(made_for)
        } else {
            DashboardsEvent::Write(made_for)
        });
    }

    /// Takes the last question put on from the panel off again.
    pub(super) fn unput(&mut self, cx: &mut Context<Self>) {
        let adding = self.open.as_ref().and_then(|open| open.adding.as_ref());
        if let Some((_, tile)) = adding.and_then(|adding| adding.put.last().copied()) {
            self.unput_tile(tile, cx);
        }
    }

    fn unput_tile(&mut self, tile: u32, cx: &mut Context<Self>) {
        if let Some(adding) = self.open.as_mut().and_then(|open| open.adding.as_mut()) {
            adding.put.retain(|(_, put)| *put != tile);
        }
        self.take_off(tile, cx);
    }

    /// The dashboard shown is `board` from here on, and kept as it: at once
    /// on the page, then in the store. With `read`, its new tiles are read.
    pub(super) fn save_shown(&mut self, board: Board, read: bool, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(id) = open.id else {
            return;
        };
        let kept = board.clone(); // the store's own copy
        // An id is given again: no answer outlives its tile.
        open.answers
            .retain(|answer| board.tile(answer.tile).is_some());
        open.changed
            .retain(|change| board.tile(change.tile).is_some());
        open.board = board;
        open.saving += 1;
        self.keep(
            move |store, _| store.save_dashboard(id, &kept),
            move |view, done, cx| {
                if let Some(open) = view.opened(Some(id)) {
                    open.saving = open.saving.saturating_sub(1);
                }
                if let Err(reason) = done {
                    view.trouble(reason);
                }
                // What was read while it was being kept counts now.
                let list = std::mem::take(&mut view.list);
                view.listed(list);
                if read {
                    view.redraw(cx);
                    view.read(cx);
                }
            },
            cx,
        );
        cx.notify();
    }

    /// Shows tile `tile`: its page, scrolled to it, and a ring around it
    /// for a moment.
    pub(super) fn show_landed(&mut self, tile: u32, cx: &mut Context<Self>) {
        self.show_tab_of(tile, cx);
        let Some(open) = &mut self.open else {
            return;
        };
        let ends = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(RINGED).await;
            view.update(cx, |view, cx| {
                if let Some(open) = &mut view.open {
                    open.landed = None;
                }
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        });
        open.landed = Some((tile, ends));
        let (placed, _) = Self::arranged(open);
        let Some((_, spot)) = placed.iter().find(|(id, _)| *id == tile) else {
            return;
        };
        let now = self.scroll.offset();
        let seen = f32::from(self.scroll.bounds().size.height);
        let (top, bottom) = (down(spot.y), down(spot.y) + tall(spot.h));
        let above = -f32::from(now.y);
        if top < above || bottom > above + seen {
            // Its top near the page's; drawing holds it to what there is.
            let y = px(-(top - S4).max(0.));
            self.scroll.set_offset(gpui::Point { y, ..now });
        }
        cx.notify();
    }

    // ---- Drawing ----

    /// The panel's list: every question, and while the dashboard is being
    /// changed the words and pages it can have too.
    pub(super) fn adding_side(
        &self,
        adding: &Adding,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let editing = self.editing();
        let there = self
            .open
            .as_ref()
            .map_or_default(|open| open.board.questions());
        let typed = adding.find.read(cx).text().trim();
        let all = self.questions.read(cx).all();
        let beside = |words: String| {
            div()
                .flex_none()
                .max_w(px(80.))
                .truncate()
                .small()
                .text_color(rgb(palette.muted))
                .child(words)
        };
        let rows: Vec<AnyElement> = all
            .iter()
            .filter(|q| holds(&q.name, typed))
            .map(|question| {
                let id = question.id;
                let key = id.unsigned_abs();
                let on_it = there.contains(&id);
                let put = adding.put.iter().find(|(put, _)| *put == id && on_it);
                let row = question_row(("put", key), &question.name, question.look.chart, palette)
                    .debug_selector(move || format!("put-{key}"))
                    .when(on_it, |d| d.text_color(rgb(palette.muted)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.put_question(id, window, cx);
                        view.go_on_finding(window, cx);
                    }));
                let row = match put.filter(|_| !editing) {
                    Some((_, tile)) => row.child(Self::unput_button(key, *tile, palette, cx)),
                    None if on_it => row.child(beside("On it".to_owned())),
                    // Two called the same are told apart by where they are.
                    None if all.iter().any(|q| q.id != id && q.name == question.name) => {
                        row.child(beside(question.folder.to_string()))
                    }
                    None => row,
                };
                // One already on it is only shown.
                if editing && !on_it {
                    Self::held_by(row, What::Question(id), cx).into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect();
        let said = match (all.is_empty(), rows.is_empty(), editing) {
            (true, ..) => "No questions yet. Make the first one below.",
            (_, true, _) => "No question by that name",
            (.., true) => "Drag one in, or press it",
            (.., false) => "Press one to put it on",
        };
        div()
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .debug_selector(|| "adding".to_owned())
            .child(
                div()
                    .flex_none()
                    .px(px(S4))
                    .pt(px(S3))
                    .pb(px(S1))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(div().flex_1().semibold().child("Add a question"))
                            .child(
                                icon_button("adding-close", Icon::Close, palette.muted, palette)
                                    .debug_selector(|| "adding-close".to_owned())
                                    .tooltip(tip("Close", Some("esc")))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.close_adding(window, cx);
                                    })),
                            ),
                    )
                    // An entity handle is a cheap reference.
                    .child(adding.find.clone()),
            )
            .child(
                div()
                    .id("to-put-on")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(S2))
                    .child(list_heading(said, palette))
                    .children(rows)
                    .when(editing, |d| d.children(Self::other_rows(palette, cx))),
            )
            .child(self.new_ones(palette, cx))
    }

    /// Takes back one put on just now, where "On it" would stand.
    fn unput_button(key: u64, tile: u32, palette: &Palette, cx: &Context<Self>) -> Stateful<Div> {
        Button::new(("unput", key), "Undo")
            .kind(Kind::Quiet)
            .small()
            .render(palette)
            // Its word ends where "On it" does.
            .mr(px(-S2))
            .debug_selector(move || format!("unput-{key}"))
            .on_click(cx.listener(move |view, _, window, cx| {
                cx.stop_propagation();
                view.unput_tile(tile, cx);
                view.go_on_finding(window, cx);
            }))
    }

    /// Words and pages, while the dashboard is being changed.
    fn other_rows(palette: &Palette, cx: &Context<Self>) -> [AnyElement; 5] {
        let word = |id: &'static str, which: Icon, label: &'static str, what: What| {
            let row = put_row(id, which, label, palette)
                .on_click(cx.listener(move |view, _, window, cx| view.add(what, window, cx)));
            Self::held_by(row, what, cx).into_any_element()
        };
        [
            list_heading("Words", palette).into_any_element(),
            word("put-heading", Icon::Heading, "Heading", What::Heading),
            word("put-text", Icon::Text, "Text", What::Text),
            list_heading("Pages", palette).into_any_element(),
            put_row("put-tab", Icon::Plus, "Tab", palette)
                .on_click(cx.listener(|view, _, window, cx| view.add_tab(window, cx)))
                .into_any_element(),
        ]
    }

    /// One that isn't there yet, always in view at the panel's foot.
    fn new_ones(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex_none()
            .px(px(S2))
            .pb(px(S2))
            .border_t_1()
            .border_color(rgb(palette.line))
            .child(list_heading("Or make one", palette))
            .child(
                put_row("put-query", Icon::Code, "Write a query", palette)
                    .on_click(cx.listener(|view, _, _, cx| view.make_one(false, cx))),
            )
            .when(self.ai_on(cx), |d| {
                d.child(
                    put_row("put-ask", Icon::Chat, "Ask for it", palette)
                        .on_click(cx.listener(|view, _, _, cx| view.make_one(true, cx))),
                )
            })
    }
}

fn put_row(id: &'static str, which: Icon, label: &'static str, palette: &Palette) -> Stateful<Div> {
    list_row(palette)
        .id(id)
        .debug_selector(move || id.to_owned())
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover_side)))
        .child(icon(which, ICON, palette.quiet_ink))
        .child(label)
}
