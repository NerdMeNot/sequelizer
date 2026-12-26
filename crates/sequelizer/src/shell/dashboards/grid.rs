//! The tiles on their twelve columns, and while one is held the room the
//! others make for it.

use gpui::{
    AnyElement, Context, Div, DragMoveEvent, IntoElement, ParentElement, Styled, Window, div,
    prelude::*, px, relative, rgb,
};
use sequelizer_engine::dashboard::grid::{COLUMNS, Placed, Spot, Way, foot, settle};

use super::edit::{GAP, ROW, What};
use super::page::FOOT;
use super::{
    Answer, Dashboards, MoveDown, MoveLeft, MoveRight, MoveUp, Narrower, Open, Shorter, TakeOff,
    Taller, Undo, Wider,
};
use crate::theme::Palette;
use crate::theme::size::{PAGE, RADIUS_LARGE};

/// A row's place from the top.
pub(super) fn down(rows: u16) -> f32 {
    f32::from(rows) * (ROW + GAP)
}

/// How tall a tile of `h` rows is.
pub(super) fn tall(h: u16) -> f32 {
    down(h) - GAP
}

/// What holds a tile at `spot`: the space after it is its own.
fn at(spot: Spot) -> Div {
    let share = |columns: u16| relative(f32::from(columns) / f32::from(COLUMNS));
    div()
        .absolute()
        .left(share(spot.x))
        .top(px(down(spot.y)))
        .w(share(spot.w))
        .h(px(down(spot.h)))
        .pr(px(GAP))
        .pb(px(GAP))
}

impl Dashboards {
    /// The board as it is drawn: with what is held where it would land,
    /// and without the tiles that hide when they are empty.
    pub(super) fn arranged(open: &Open) -> (Vec<Placed>, &sequelizer_engine::dashboard::Board) {
        let held = open.edit.as_ref().and_then(|edit| edit.held.as_ref());
        if let Some((next, _)) = held.and_then(|held| held.next.as_ref()) {
            return (next.placed(open.tab()), next);
        }
        if open.edit.is_some() {
            return (open.board.placed(open.tab()), &open.board);
        }
        let shown = open.board.on(open.tab()).filter(|tile| {
            let hides = tile.shown().is_some_and(|shown| shown.hide_empty);
            let answer = open.answer(tile.id).map(|answer| &answer.answer);
            !(hides && matches!(answer, Some(Answer::Read(read)) if read.listed.rows.is_empty()))
        });
        let placed: Vec<Placed> = shown.map(|tile| (tile.id, tile.spot)).collect();
        (settle(&placed), &open.board)
    }

    pub(super) fn board(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let editing = open.edit.is_some();
        let (placed, board) = Self::arranged(open);
        let held = open.edit.as_ref().and_then(|edit| edit.held.as_ref());
        let over = held.and_then(|held| Some((held, held.next.as_ref()?.1)));
        let empty = placed.is_empty() && open.board.on(open.tab()).next().is_none();
        let tiles = placed.iter().filter_map(|&(id, spot)| {
            let tile = board.tile(id)?;
            let is_held = over.is_some_and(|(_, held)| held == id);
            if let Some((held, _)) = over.filter(|_| is_held)
                && !matches!(held.what, What::Corner(_))
            {
                // The room made for it, and the tile over the pointer.
                let slot = at(spot).child(
                    div()
                        .size_full()
                        .rounded(px(RADIUS_LARGE))
                        .border_1()
                        .border_dashed()
                        .border_color(rgb(palette.accent))
                        .bg(rgb(palette.chip)),
                );
                let card = div()
                    .absolute()
                    .left(held.at.x)
                    .top(held.at.y)
                    .w(px(f32::from(spot.w).mul_add(held.column, -GAP)))
                    .h(px(tall(spot.h)))
                    .child(self.tile(open, tile, spot, true, window, palette, cx));
                return Some(vec![slot, div().child(gpui::deferred(card))]);
            }
            Some(vec![at(spot).child(
                self.tile(open, tile, spot, false, window, palette, cx),
            )])
        });
        let rows = foot(&placed);
        let grid = div()
            .id("board")
            .debug_selector(|| "board".to_owned())
            .relative()
            // Each tile has its space after it: the last one's is outside.
            .mr(px(-GAP))
            // Room to drop something under them all.
            .h(px(down(rows) + if editing { down(4) } else { 0. }))
            .min_h(px(down(if editing || empty { 11 } else { 1 })))
            .when(editing, |d| {
                d.on_drag_move(cx.listener(|view, event: &DragMoveEvent<What>, _, cx| {
                    view.held_over(event, cx);
                }))
            })
            .children(tiles.flatten())
            .when(empty, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .pr(px(GAP))
                        .child(self.empty_board(open, palette, cx)),
                )
            });
        let page = div()
            .id("dashboard-tiles")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .track_focus(&self.focus)
            .key_context(Self::tiles_context())
            .px(px(PAGE))
            .pb(px(FOOT))
            .when(editing, |d| {
                d.on_click(cx.listener(|view, _, window, cx| {
                    // A press on the ground lets go of the tile picked.
                    view.pick(None, cx);
                    view.focus.focus(window, cx);
                }))
            })
            .child(grid);
        let page = Self::by_keys(page, cx);
        Self::taking(page, cx).into_any_element()
    }

    fn by_keys<E: InteractiveElement>(element: E, cx: &Context<Self>) -> E {
        element
            .on_action(cx.listener(|view, _: &Undo, window, cx| view.undo(window, cx)))
            .on_action(cx.listener(|view, _: &TakeOff, _, cx| {
                if let Some(id) = view.edit_mut().and_then(|edit| edit.picked) {
                    view.take_off(id, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &MoveLeft, _, cx| view.step(Way::Left, cx)))
            .on_action(cx.listener(|view, _: &MoveRight, _, cx| view.step(Way::Right, cx)))
            .on_action(cx.listener(|view, _: &MoveUp, _, cx| view.step(Way::Up, cx)))
            .on_action(cx.listener(|view, _: &MoveDown, _, cx| view.step(Way::Down, cx)))
            .on_action(cx.listener(|view, _: &Narrower, _, cx| view.stretch(Way::Left, cx)))
            .on_action(cx.listener(|view, _: &Wider, _, cx| view.stretch(Way::Right, cx)))
            .on_action(cx.listener(|view, _: &Shorter, _, cx| view.stretch(Way::Up, cx)))
            .on_action(cx.listener(|view, _: &Taller, _, cx| view.stretch(Way::Down, cx)))
    }
}
