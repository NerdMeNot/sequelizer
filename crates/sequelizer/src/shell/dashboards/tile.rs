//! One tile: a question's name over its answer, drawn as large as the
//! tile is, or a few words.

use std::rc::Rc;

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::chart::Chart;
use sequelizer_engine::dashboard::grid::Spot;
use sequelizer_engine::dashboard::{Shown, Shows, Tile};

use super::edit::What;
use super::grid::tall;
use super::hears::heard;
use super::side::listens_chip;
use super::{Answer, Dashboards, Open, Pop, Read};
use crate::assets::Icon;
use crate::charts;
use crate::motion::waiting;
use crate::shell::questions::reader::OFFLINE;
use crate::theme::Palette;
use crate::theme::size::{CONTROL, ICON, RADIUS_LARGE, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, icon, icon_button, popover_shadow, tip};

/// A tile's name, and the space over and under what it shows.
const NAME: f32 = 24.;
const AROUND: f32 = 10. + 6. + S3;
/// The names under a chart's marks.
pub(in crate::shell) const UNDER: f32 = 36.;
/// The colours' names over a chart of several series.
pub(in crate::shell) const LEGEND: f32 = 28.;

impl Dashboards {
    /// What a tile is called here.
    pub(super) fn name_of(&self, shown: &Shown, cx: &gpui::App) -> String {
        let own = shown.name.as_deref();
        let question = || self.question(shown.question, cx).map(|q| &*q.name);
        own.or_else(question).unwrap_or_default().to_owned()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "a tile is drawn from the page's whole state"
    )]
    pub(super) fn tile(
        &self,
        open: &Open,
        tile: &Tile,
        spot: Spot,
        held: bool,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = tile.id;
        let edit = open.edit.as_deref();
        let picked = edit.is_some_and(|edit| edit.picked == Some(id));
        let heading = matches!(tile.shows, Shows::Heading(_));
        let landed = open.landed.as_ref().is_some_and(|(tile, _)| *tile == id);
        let edge = if picked || held || landed {
            palette.accent
        } else if heading {
            palette.tree
        } else {
            palette.border
        };
        let card = div()
            .id(("tile", id))
            .debug_selector(move || format!("tile-{id}"))
            .group("tile")
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .px(px(S4))
            .pt(px(S2))
            .pb(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(edge))
            .bg(rgb(if heading { palette.tree } else { palette.work }))
            .when(held, |d| d.shadow(popover_shadow(palette)))
            .child(match &tile.shows {
                Shows::Heading(said) => {
                    let words = div().heading().truncate().child(said.to_string());
                    self.top(open, tile, words, window, palette, cx)
                }
                Shows::Text(said) => {
                    let words = div().prose().child(said.to_string());
                    self.top(open, tile, words, window, palette, cx)
                        .items_start()
                }
                Shows::Question(shown) => {
                    let name = div().semibold().truncate().child(self.name_of(shown, cx));
                    self.top(open, tile, name, window, palette, cx)
                }
            });
        let chip = self
            .listens(open, tile, window, palette, cx)
            .or_else(|| self.changed_strip(open, id, palette, cx));
        // A low tile has no room for a line of its own: beside the figure.
        let low = spot.h <= 2;
        let chipped = if chip.is_some() && !low {
            CONTROL + S1
        } else {
            0.
        };
        let card = card.children(chip.map(|chip| {
            if low {
                chip.absolute().right(px(S4)).bottom(px(24.))
            } else {
                chip
            }
        }));
        let card = match &tile.shows {
            Shows::Question(shown) => {
                let room = tall(spot.h) - NAME - AROUND - chipped;
                card.child(self.answer(open, id, shown, room, palette, cx))
            }
            Shows::Heading(_) | Shows::Text(_) => card,
        };
        if edit.is_none() {
            return card.into_any_element();
        }
        let card = card
            .cursor_grab()
            .when(!picked, |d| {
                d.hover(|s| s.border_color(rgb(palette.strong)))
            })
            .on_click(cx.listener(move |view, _, window, cx| {
                cx.stop_propagation();
                view.pick(Some(id), cx);
                view.focus.focus(window, cx);
            }))
            .child(Self::corner(id, palette, cx));
        Self::held_by(card, What::Tile(id), cx).into_any_element()
    }

    /// The tile's name, held by it while the dashboard is changed, and
    /// what can be done with the tile.
    fn top(
        &self,
        open: &Open,
        tile: &Tile,
        name: Div,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let id = tile.id;
        let editing = open.edit.is_some();
        let row = div()
            .flex_none()
            .min_h(px(NAME))
            .flex()
            .items_center()
            .gap(px(S1))
            .when(editing, |d| {
                d.child(
                    div()
                        .ml(px(-S1))
                        .child(icon(Icon::Grip, ICON, palette.quiet_ink)),
                )
            })
            .child(name.flex_1().min_w_0());
        if editing {
            return row
                .child(
                    icon_button(("tile-gear", id), Icon::Gear, palette.muted, palette)
                        .debug_selector(move || format!("tile-gear-{id}"))
                        .tooltip(tip("This tile", None))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.open_tile(id, window, cx);
                        })),
                )
                .child(
                    icon_button(("tile-close", id), Icon::Close, palette.muted, palette)
                        .debug_selector(move || format!("tile-close-{id}"))
                        .tooltip(tip("Take off this dashboard", None))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.take_off(id, cx);
                        })),
                );
        }
        let Some(shown) = tile.shown() else {
            return row;
        };
        let closer = open.answer(id).and_then(|answer| answer.closer);
        let closer = closer.map(|step| {
            div()
                .flex_none()
                .small()
                .text_color(rgb(palette.muted))
                .debug_selector(move || format!("tile-closer-{id}"))
                .child(format!("by {}", step.word()))
        });
        row.children(closer)
            .children(self.unheard(open, shown, palette))
            .child(
                div()
                    .relative()
                    .child(
                        icon_button(("tile-more", id), Icon::More, palette.muted, palette)
                            .debug_selector(move || format!("tile-more-{id}"))
                            .tooltip(tip("More", None))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(open) = &mut view.open {
                                    open.pop = Some(Pop::Menu(id));
                                }
                                cx.notify();
                            })),
                    )
                    .children(self.pop(
                        |pop| match pop {
                            Pop::Menu(tile) | Pop::Reshape { tile, .. } => *tile == id,
                            _ => false,
                        },
                        window,
                        palette,
                        cx,
                    )),
            )
    }

    /// Pulled, it stretches the tile.
    fn corner(id: u32, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let corner = div()
            .id(("tile-corner", id))
            .debug_selector(move || format!("tile-corner-{id}"))
            .absolute()
            .right_0()
            .bottom_0()
            .size(px(18.))
            .cursor_nwse_resize()
            .child(
                div()
                    .absolute()
                    .right(px(5.))
                    .bottom(px(5.))
                    .size(px(8.))
                    .border_r_2()
                    .border_b_2()
                    .border_color(rgb(palette.quiet_ink)),
            );
        Self::held_by(corner, What::Corner(id), cx)
    }

    /// While a filter is shown at the side: what it fills in here.
    fn listens(
        &self,
        open: &Open,
        tile: &Tile,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let filter = open.filter_shown()?;
        let shown = tile.shown()?;
        let id = tile.id;
        let heard = heard(filter, shown, self.asks_of(shown.question)?, &self.source);
        let said = heard.map(|heard| heard.said());
        let chip = listens_chip(id, said, &filter.called, palette).on_click(cx.listener(
            move |view, _, _, cx| {
                cx.stop_propagation();
                if let Some(open) = &mut view.open {
                    open.pop = Some(Pop::Fills(id));
                }
                cx.notify();
            },
        ));
        Some(
            div()
                .flex_none()
                .flex()
                .child(div().relative().child(chip).children(self.pop(
                    |pop| matches!(pop, Pop::Fills(tile) if *tile == id),
                    window,
                    palette,
                    cx,
                ))),
        )
    }

    /// The answer, in the `room` there is for it.
    fn answer(
        &self,
        open: &Open,
        id: u32,
        shown: &Shown,
        room: f32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let ground = || div().flex_1().min_h_0().overflow_hidden();
        let said = |words: String| {
            let words = div().small().text_color(rgb(palette.muted)).child(words);
            ground().child(words)
        };
        // Nothing moves as it comes: the tile is as large either way.
        match open.answer(id).map(|answer| &answer.answer) {
            None | Some(Answer::Nothing) => said(if open.reading.is_some() {
                "Reading\u{2026}".to_owned()
            } else if self.asks_of(shown.question).is_none() {
                String::new()
            } else {
                "Not read yet".to_owned()
            }),
            Some(Answer::Needs(called)) => said(format!("{called} needs a value.")),
            Some(Answer::Failed(why)) if *why == OFFLINE => said("Not read yet".to_owned()),
            Some(Answer::Failed(why)) => ground()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(S2))
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.danger))
                        .child(why.clone()), // a cheap shared string
                )
                .child(
                    Button::new(("tile-again", id), "Try again")
                        .small()
                        .render(palette)
                        .debug_selector(move || format!("tile-again-{id}"))
                        .on_click(cx.listener(move |view, _, _, cx| view.read_tile(id, cx))),
                ),
            Some(Answer::Read(read)) if read.listed.rows.is_empty() => said("No rows".to_owned()),
            Some(Answer::Read(read)) => {
                let called = self.name_of(shown, cx);
                let press = Self::press(open, id, cx);
                let drawn = Self::drawn(id, read, (&called, room), press, palette);
                if open.awaited.contains(&id) {
                    ground().child(waiting(
                        ("tile-awaited", id),
                        div().size_full().child(drawn),
                    ))
                } else {
                    ground().child(drawn)
                }
            }
        }
    }

    fn drawn(
        id: u32,
        read: &Read,
        (called, room): (&str, f32),
        press: Option<charts::Press>,
        palette: &Palette,
    ) -> AnyElement {
        let name = format!("tile-{id}");
        let legend = if read.drawn.series() > 1 { LEGEND } else { 0. };
        // A table's names are its own: nothing is said under it.
        let under = if read.drawn.chart() == Chart::Pivot {
            0.
        } else {
            UNDER
        };
        let height = (room - under - legend).max(40.);
        match read
            .drawn
            .on_tile(&name, called, height, press.as_ref(), palette)
        {
            Some(drawn) => {
                // What has no height of its own stands in the middle.
                let middle = matches!(
                    read.drawn.chart(),
                    Chart::Share | Chart::Funnel | Chart::Goal
                );
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .when(middle, Styled::justify_center)
                    .child(drawn)
                    .into_any_element()
            }
            // The rows are shared with the list that draws them.
            None => charts::table(
                &name,
                &Rc::clone(&read.listed),
                &charts::Ways {
                    press,
                    sorted: None,
                },
                palette,
            ),
        }
    }

    /// A filter over the page that says something this tile doesn't hear.
    fn unheard(&self, open: &Open, shown: &Shown, palette: &Palette) -> Option<Div> {
        if open.edit.is_some() {
            return None;
        }
        let asks = self.asks_of(shown.question)?;
        let filter = open.board.filters.iter().find(|filter| {
            let holds = !open.values.of(filter).all().is_empty();
            holds && heard(filter, shown, asks, &self.source).is_none()
        })?;
        Some(
            div()
                .flex_none()
                .small()
                .text_color(rgb(palette.muted))
                .child(SharedString::from(format!(
                    "Doesn\u{2019}t use {}",
                    filter.called
                ))),
        )
    }
}
