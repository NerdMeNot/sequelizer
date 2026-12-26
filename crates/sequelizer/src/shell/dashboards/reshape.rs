//! A tile changed in the person's words, where it stands: for now, on
//! this dashboard alone. Keep has the question ask it from then on, or,
//! where the question is on another tile too, makes one of its own, so
//! nothing changes where nobody is looking.

use gpui::{
    App, Context, Div, Focusable as _, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::chart::{Look, Rows};
use sequelizer_engine::dashboard::Shown;
use sequelizer_engine::question::CameFrom;
use sequelizer_sql::reshape::Reshaped;
use sequelizer_store::NewQuestion;

use super::{Answer, Dashboards, DashboardsEvent, Open, Pop};
use crate::charts::Listed;
use crate::shell::questions::Questions;
use crate::shell::questions::sheet::Sheet;
use crate::shell::reshape::{Changed, Reshape, ReshapeBox, say_there, suits};
use crate::theme::Palette;
use crate::theme::size::{CONTROL, S1};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, tip};

/// A tile's question as it was changed, before the page's own filters.
pub(super) struct TileChange {
    pub tile: u32,
    pub sheet: Sheet,
    changed: Changed,
}

impl Open {
    pub(super) fn changed(&self, tile: u32) -> Option<&TileChange> {
        self.changed.iter().find(|change| change.tile == tile)
    }
}

impl Dashboards {
    /// How tile `tile` of dashboard `id`, open or left behind, is drawn.
    pub(super) fn opened_as(&self, id: Option<i64>, tile: u32, shown: &Shown, cx: &App) -> Look {
        let mut all = self.open.iter().chain(&self.seen);
        all.find(|open| open.id == id).map_or_else(
            || self.look_of(shown, cx),
            |open| self.look_now(open, tile, shown, cx),
        )
    }

    /// `look`, or what suits `listed` where tile `tile` was changed and its
    /// rows can't be drawn so any more.
    pub(super) fn suited(
        &mut self,
        id: Option<i64>,
        tile: u32,
        look: Look,
        listed: &Listed,
    ) -> Look {
        let change = self.opened(id).and_then(|open| {
            let mut all = open.changed.iter_mut();
            all.find(|change| change.tile == tile)
        });
        let rows = Rows::new(&listed.columns, &listed.rows);
        match change {
            Some(change) if !rows.fits(look.chart) => {
                change.sheet.look = Look::of(rows.pick());
                change.sheet.look.clone() // the drawing keeps its own
            }
            _ => look,
        }
    }

    /// Opens the box tile `tile` is changed in.
    pub(super) fn reshape_tile(&mut self, tile: u32, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.source.clone(); // the catalog is shared
        let assistant = self.questions.read(cx).assistant();
        let Some(open) = &self.open else {
            return;
        };
        let Some(shown) = open.board.tile(tile).and_then(|tile| tile.shown()) else {
            return;
        };
        // The question alone: the page's filters go on it as ever.
        let Some(sheet) = self.unfiltered(open, tile, shown, cx) else {
            return;
        };
        let suits = match open.answer(tile).map(|answer| &answer.answer) {
            Some(Answer::Read(read)) => suits(&read.listed),
            _ => Vec::new(),
        };
        let name = self.name_of(shown, cx);
        let words = cx.new(|cx| ReshapeBox::new((&name, sheet), suits, source, assistant, cx));
        window.focus(&words.focus_handle(cx), cx);
        let events = cx.subscribe(&words, move |view, _, event: &Reshape, cx| match event {
            // The page's own copy: the event goes once all heard it.
            Reshape::To(change) => view.take_change(tile, change.clone(), cx),
            Reshape::Ask(words) => {
                view.close_pop(cx);
                let id = view.shown();
                let about = id.and_then(|id| view.about(id, tile, cx)).map(Box::new);
                cx.emit(DashboardsEvent::Ask(about));
                say_there(view.questions.read(cx).assistant(), words, cx);
            }
        });
        if let Some(open) = &mut self.open {
            open.pop = Some(Pop::Reshape {
                tile,
                words,
                _events: events,
            });
        }
        cx.notify();
    }

    fn unfiltered(&self, open: &Open, tile: u32, shown: &Shown, cx: &App) -> Option<Sheet> {
        if let Some(change) = open.changed(tile) {
            return Some(change.sheet.clone()); // changed again from there
        }
        let asks = self.asks_of(shown.question)?.clone(); // the sheet's own
        Some(Sheet::new(asks, self.look_of(shown, cx)))
    }

    fn take_change(&mut self, tile: u32, change: Reshaped, cx: &mut Context<Self>) {
        let was = self.open.as_ref().and_then(|open| {
            let shown = open.board.tile(tile)?.shown()?;
            self.unfiltered(open, tile, shown, cx)
        });
        let (Some(open), Some(was)) = (&mut self.open, was) else {
            return;
        };
        open.pop = None;
        let at = open.changed.iter().position(|one| one.tile == tile);
        let earlier = at.map(|at| open.changed.swap_remove(at).changed);
        let (sheet, changed) = Changed::of(was, change, earlier);
        open.changed.push(TileChange {
            tile,
            sheet,
            changed,
        });
        self.redraw(cx);
        self.read(cx);
        cx.notify();
    }

    /// Tile `tile` is as it is kept again.
    fn let_change_go(&mut self, id: Option<i64>, tile: u32, cx: &mut Context<Self>) {
        if let Some(open) = self.opened(id) {
            open.changed.retain(|change| change.tile != tile);
        }
        self.redraw(cx);
        self.read(cx);
        cx.notify();
    }

    /// Whether `question` is on another tile, here or on another dashboard.
    fn is_elsewhere(&self, open: &Open, tile: u32, question: i64) -> bool {
        let here = open.board.tiles.iter().filter(|one| one.id != tile);
        let others = self.list.iter().filter(|one| Some(one.id) != open.id);
        here.chain(others.flat_map(|one| &one.board.tiles))
            .filter_map(|tile| tile.shown())
            .any(|shown| shown.question == question)
    }

    fn keep_change(&mut self, tile: u32, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let (Some(change), Some(shown)) = (
            open.changed(tile),
            open.board.tile(tile).and_then(|tile| tile.shown()),
        ) else {
            return;
        };
        let (id, question) = (open.id, shown.question);
        let same = self
            .asks_of(question)
            .is_some_and(|asks| asks.sql == change.sheet.asks.sql);
        // Whoever keeps them has their own copies: the tile goes on as it
        // is until they have.
        let (asks, look) = (change.sheet.asks.clone(), change.sheet.look.clone());
        if same {
            // Drawn another way here: the tile's own look.
            let board = open.board.clone().changing(tile, |shown| Shown {
                look: Some(look),
                ..shown
            });
            self.save_shown(board, false, cx);
            self.let_change_go(id, tile, cx);
            return;
        }
        let page = cx.weak_entity();
        if !self.is_elsewhere(open, tile, question) {
            let own_look = shown.look.is_some().then(|| look.clone()); // the tile's
            self.questions.update(cx, |questions, cx| {
                let then = move |_: &mut Questions, done, cx: &mut Context<Questions>| {
                    page.update(cx, |view, cx| view.kept(id, tile, done, own_look, cx))
                        // The window closed meanwhile.
                        .ok();
                };
                questions.keep_changed(question, (asks, look), then, cx);
            });
            return;
        }
        let known = self.question(question, cx);
        let new = NewQuestion {
            name: format!("{}: {}", self.name_of(shown, cx), change.changed.said).into(),
            folder: known.map_or_else(Box::default, |known| known.folder.clone()),
            came: CameFrom::Questions,
            asks,
            look,
            ..NewQuestion::default()
        };
        self.questions.update(cx, |questions, cx| {
            questions.save_new(
                new,
                move |_, saved, cx| {
                    page.update(cx, |view, cx| view.put_instead(id, tile, saved, cx))
                        // The window closed meanwhile.
                        .ok();
                },
                cx,
            );
        });
    }

    /// The question asks what tile `tile` was changed to: the tile has its
    /// `look` too, where it had one of its own.
    fn kept(
        &mut self,
        id: Option<i64>,
        tile: u32,
        done: Result<(), SharedString>,
        look: Option<Look>,
        cx: &mut Context<Self>,
    ) {
        if let Err(reason) = done {
            self.trouble(reason);
            cx.notify();
            return;
        }
        if let Some(look) = look {
            self.on_tile(
                id,
                tile,
                |shown| Shown {
                    look: Some(look),
                    ..shown
                },
                cx,
            );
        }
        self.once_read(id, tile, cx);
    }

    /// The change is question `saved` now, which goes where the tile's was.
    fn put_instead(
        &mut self,
        id: Option<i64>,
        tile: u32,
        saved: Result<i64, SharedString>,
        cx: &mut Context<Self>,
    ) {
        match saved {
            Ok(question) => {
                self.on_tile(
                    id,
                    tile,
                    |shown| Shown {
                        question,
                        look: None,
                        ..shown
                    },
                    cx,
                );
                self.once_read(id, tile, cx);
            }
            Err(reason) => {
                self.trouble(reason);
                cx.notify();
            }
        }
    }

    /// Changes what tile `tile` shows on dashboard `id`, and keeps it.
    fn on_tile(
        &mut self,
        id: Option<i64>,
        tile: u32,
        change: impl FnOnce(Shown) -> Shown,
        cx: &mut Context<Self>,
    ) {
        // Gone to another one meanwhile, that one is left as it is.
        if let Some(open) = self.open.as_ref().filter(|open| open.id == id) {
            let board = open.board.clone().changing(tile, change); // the page's next
            self.save_shown(board, false, cx);
        }
    }

    /// Lets the change go once what the questions ask is read again, so the
    /// tile never shows the one before in between.
    fn once_read(&self, id: Option<i64>, tile: u32, cx: &Context<Self>) {
        self.keep(
            |_, _| Ok(()),
            move |view, _, cx| view.let_change_go(id, tile, cx),
            cx,
        );
    }

    /// Under a tile changed for now: what changed, Undo and Keep.
    pub(super) fn changed_strip(
        &self,
        open: &Open,
        tile: u32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let change = open.changed(tile)?;
        let shown = open.board.tile(tile)?.shown()?;
        let line = change.changed.line();
        let keeps = if self.is_elsewhere(open, tile, shown.question) {
            "As a question of its own: this one is on another tile too"
        } else {
            "The question is changed; its version before is kept"
        };
        Some(
            div()
                .flex_none()
                .h(px(CONTROL))
                .flex()
                .items_center()
                .gap(px(S1))
                .small()
                .bg(rgb(palette.work))
                .debug_selector(move || format!("tile-changed-{tile}"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(line),
                )
                .child(
                    Button::new(("tile-undo", tile), "Undo")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .debug_selector(move || format!("tile-undo-{tile}"))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let id = view.shown();
                            view.let_change_go(id, tile, cx);
                        })),
                )
                .child(
                    Button::new(("tile-keep", tile), "Keep")
                        .small()
                        .render(palette)
                        .debug_selector(move || format!("tile-keep-{tile}"))
                        .tooltip(tip(keeps, None))
                        .on_click(cx.listener(move |view, _, _, cx| view.keep_change(tile, cx))),
                ),
        )
    }
}
