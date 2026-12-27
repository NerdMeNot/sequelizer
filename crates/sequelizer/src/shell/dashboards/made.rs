//! A first dashboard, made from a table: what it asks is decided from the
//! table's columns and what is known of them (`sequelizer-sql`'s `begin`),
//! with no AI. It opens being changed: Done keeps it, and what was taken
//! off goes, as all of it does on Discard.

use gpui::{
    Context, Div, IntoElement, ParentElement, Stateful, Styled, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::dashboard::{Board, Fed, Shown, Shows};
use sequelizer_engine::question::{Accepts, Blank, CameFrom, Step, called};
use sequelizer_sql::begin::{Begin, Starts};
use sequelizer_store::NewQuestion;

use super::{Dashboards, Making, Open};
use crate::assets::Icon;
use crate::shell::questions::{answer_of, today};
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON, RADIUS_LARGE, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::icon;

/// The most tables offered to start from.
pub(super) const OFFERED: usize = 4;
/// Above this many rows a table isn't looked at first: that reads it whole.
const LOOKED: u64 = 5_000_000;
/// How many of its answers an offer names.
const NAMED: usize = 3;

/// The first names, and how many more there are.
fn names_said<S: AsRef<str>>(first: &[S], more: usize) -> String {
    let first: Vec<&str> = first.iter().map(AsRef::as_ref).collect();
    if more == 0 {
        first.join(", ")
    } else {
        format!("{} and {more} more", first.join(", "))
    }
}

fn cards_in() -> Div {
    div().max_w(px(560.)).flex().flex_col().gap(px(S2))
}

/// A dashboard there is, or could be: its name over what it shows.
fn card(
    id: (&'static str, usize),
    enabled: bool,
    mark: impl IntoElement,
    (name, said): (&str, String),
    palette: &Palette,
) -> Stateful<Div> {
    let hover = palette.hover;
    let words = div()
        .flex_1()
        .min_w_0()
        // Shown text is owned by the element.
        .child(div().medium().truncate().child(name.to_owned()))
        .child(
            div()
                .small()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(said),
        );
    div()
        .id(id)
        .p(px(S3))
        .flex()
        .items_start()
        .gap(px(S3))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.line))
        .bg(rgb(palette.work))
        .when(enabled, |d| {
            d.cursor_pointer().hover(move |s| s.bg(rgb(hover)))
        })
        .child(div().pt(px(HAIR)).child(mark))
        .child(words)
}

impl Dashboards {
    /// The tables a first dashboard can be made from, and what it would
    /// show, a press each.
    pub(super) fn starting_points(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let begins = self.questions.read(cx).begins(OFFERED, cx);
        if begins.is_empty() {
            return None;
        }
        let making = self.making.is_reading();
        let cards = begins.into_iter().enumerate().map(|(at, begin)| {
            let asked = begin.dashboard(self.source.dialect, Step::Month);
            let mut names = asked.iter().map(|starts| &*starts.name).skip(1);
            let first: Vec<&str> = names.by_ref().take(NAMED).collect();
            let more = names.count();
            let mark = icon(Icon::Table, ICON, palette.kinds.table);
            let names = (&*begin.table().table, names_said(&first, more));
            card(("make-from", at), !making, mark, names, palette)
                .debug_selector(move || format!("make-from-{at}"))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.make(&begin, window, cx);
                }))
        });
        Some(cards_in().children(cards))
    }

    /// Every dashboard with what it shows, a press each. Nothing is read
    /// for it.
    pub(super) fn kept_cards(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        cards_in().children(self.list.iter().enumerate().map(|(at, dashboard)| {
            let id = dashboard.id;
            let board = &dashboard.board;
            let tiles = board.tiles.iter().filter_map(|tile| tile.shown());
            let mut names = tiles.map(|shown| self.name_of(shown, cx));
            let first: Vec<String> = names.by_ref().take(NAMED).collect();
            let said = if first.is_empty() {
                "Nothing on it yet".to_owned()
            } else {
                names_said(&first, names.count())
            };
            let mark = icon(Icon::Overview, ICON, palette.muted);
            card(
                ("dashboard-card", at),
                true,
                mark,
                (&board.name, said),
                palette,
            )
            .debug_selector(move || format!("dashboard-card-{at}"))
            .on_click(cx.listener(move |view, _, _, cx| view.show(id, cx)))
        }))
    }

    /// Makes one from a table, its time gathered so its shape shows, and
    /// opens it to be changed.
    pub(in crate::shell) fn make(
        &mut self,
        begin: &Begin,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.making.is_reading() || self.must_finish(cx) {
            return;
        }
        let dialect = self.source.dialect;
        let table = begin.table();
        let small = self
            .source
            .catalog
            .get(table)
            .and_then(|table| table.row_estimate)
            .is_some_and(|rows| rows <= LOOKED);
        let look = begin.look(dialect).filter(|_| small);
        let reader = self.reader.downgrade();
        let begin = begin.clone(); // the reading outlives the press
        let name = called(&table.table);
        let task = cx.spawn_in(window, async move |view, cx| {
            let read = match look {
                Some(sql) => answer_of(&reader, &sql, None, 1, cx).await.ok(),
                None => None,
            };
            let row = read.as_ref().and_then(|read| read.listed.rows.first());
            let (begin, step) = begin.looked(row.map(|row| &**row), today());
            let made = (begin.dashboard(dialect, step), begin.filters());
            view.update_in(cx, |view, _, cx| view.keep_made(name, made, cx))
                // The window closed meanwhile.
                .ok();
        });
        self.making = Making::Reading { _task: task };
        cx.notify();
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) const fn is_making(&self) -> bool {
        self.making.is_reading()
    }

    /// Keeps the questions of a dashboard being made, in a folder of its
    /// name, and opens it with each on it, and the filters that suit them.
    fn keep_made(
        &mut self,
        name: String,
        (made, filters): (Vec<Starts>, Vec<(Blank, Box<str>)>),
        cx: &mut Context<Self>,
    ) {
        // Another was begun while the table was looked at: it stays.
        if self.must_finish(cx) {
            self.making = Making::No;
            return;
        }
        let looks: Vec<_> = made.iter().map(|starts| starts.look.chart).collect();
        let folder: Box<str> = name.as_str().into();
        self.keep(
            move |store, scope| {
                made.into_iter()
                    .map(|starts| {
                        let new = NewQuestion {
                            name: starts.name.into(),
                            folder: folder.clone(), // each is kept with it
                            came: CameFrom::Questions,
                            look: starts.look,
                            asks: starts.asks,
                            ..NewQuestion::default()
                        };
                        store.save_question(scope, &new)
                    })
                    .collect::<sequelizer_store::Result<Vec<i64>>>()
            },
            move |view, done, cx| {
                view.making = Making::No;
                let made = match done {
                    Ok(made) => made,
                    Err(reason) => {
                        view.trouble(reason);
                        return;
                    }
                };
                // The same, while its questions were kept.
                if view.must_finish(cx) {
                    view.forget_made(made, &Board::named(&name), cx);
                    return;
                }
                let board =
                    made.iter()
                        .zip(looks)
                        .fold(Board::named(&name), |board, (question, chart)| {
                            let shown = Shows::Question(Box::new(Shown::of(*question)));
                            board.with(0, shown, chart)
                        });
                let board = filters.into_iter().fold(board, filtered);
                let left = view.open.replace(Open::new(None, board));
                // One never kept has nothing to come back to.
                view.seen.extend(left.filter(|left| left.id.is_some()));
                view.edit_made(made, cx);
                view.questions
                    .update(cx, |questions, cx| questions.load(cx));
            },
            cx,
        );
    }

    /// Forgets those of `made` that aren't on `board`: they were made for
    /// it alone.
    pub(super) fn forget_made(&self, made: Vec<i64>, board: &Board, cx: &Context<Self>) {
        let kept = board.questions();
        let gone: Vec<i64> = made.into_iter().filter(|id| !kept.contains(id)).collect();
        if gone.is_empty() {
            return;
        }
        self.keep(
            move |store, _| {
                gone.into_iter()
                    .try_for_each(|id| store.forget_question(id).map(|_| ()))
            },
            |view, _, cx| {
                view.questions
                    .update(cx, |questions, cx| questions.load(cx));
            },
            cx,
        );
    }
}

/// `board` with `filter` over all of it. A day is told which column's: its
/// tiles read one table.
fn filtered(board: Board, (filter, column): (Blank, Box<str>)) -> Board {
    let mut board = if filter.accepts == Accepts::Date {
        let tiles: Vec<u32> = board.tiles.iter().map(|tile| tile.id).collect();
        tiles.into_iter().fold(board, |board, tile| {
            board.changing(tile, |shown| {
                // Each tile keeps what it was told.
                shown.filling(&filter.name, Some(Fed::Column(column.clone())))
            })
        })
    } else {
        board
    };
    board.filters.push(filter);
    board
}
