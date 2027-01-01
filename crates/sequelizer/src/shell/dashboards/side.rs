//! Beside a dashboard being changed: one tile's own settings, another
//! question for it, or the dashboard's filters.

use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, IntoElement, ParentElement, Stateful, Styled,
    Subscription, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::chart::{Chart, Look};
use sequelizer_engine::dashboard::{Board, Fed, Shown, Shows, Tile};
use sequelizer_engine::question::{Accepts, Blank};

use super::edit::Typing;
use super::{Answer, Dashboards, DashboardsEvent, Open, Pop};
use crate::assets::Icon;
use crate::charts;
use crate::field::{FieldEvent, TextField};
use crate::shell::filters::holds;
use crate::shell::flat::list_row;
use crate::shell::questions::list::chart_icon;
use crate::shell::questions::look::labelled;
use crate::shell::questions::sheet::value_said;
use crate::theme::Palette;
use crate::theme::size::{CONTROL, ICON, ICON_SMALL, RADIUS, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, icon_button, segmented};
use crate::units::{count, figure};

pub(super) const SIDE: f32 = 284.;

/// What the side shows.
pub(super) enum Side {
    None,
    Tile(TileForm),
    /// Another question for this tile.
    Swap {
        tile: u32,
        find: Entity<TextField>,
        _events: Subscription,
    },
    Filters(FilterForm),
}

pub(super) struct TileForm {
    tile: u32,
    /// Its name here, or its words.
    name: Entity<TextField>,
    line: Option<Entity<TextField>>,
    _events: Vec<Subscription>,
}

/// The dashboard's filters, the `at`th shown.
pub(super) struct FilterForm {
    pub at: usize,
    fields: Option<(Entity<TextField>, Entity<TextField>)>,
    _events: Vec<Subscription>,
}

impl Side {
    pub(super) const fn is_open(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// The tile it is about.
    pub(super) const fn tile(&self) -> Option<u32> {
        match self {
            Self::Tile(form) => Some(form.tile),
            Self::Swap { tile, .. } => Some(*tile),
            Self::None | Self::Filters(_) => None,
        }
    }
}

impl Dashboards {
    /// A tile's gear: what is this tile's alone.
    pub(super) fn open_tile(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tile) = self.open.as_ref().and_then(|open| open.board.tile(id)) else {
            return;
        };
        let words = matches!(tile.shows, Shows::Heading(_) | Shows::Text(_));
        let (name, line) = match &tile.shows {
            Shows::Heading(said) | Shows::Text(said) => (said.to_string(), None),
            Shows::Question(shown) => {
                let line = self.look_of(shown, cx).line;
                let line = line.map_or_default(|(at, said)| {
                    if said.is_empty() {
                        figure(at)
                    } else {
                        format!("{}, {said}", figure(at))
                    }
                });
                (self.name_of(shown, cx), Some(line))
            }
        };
        let name = cx.new(|cx| TextField::new(&name, cx));
        let line =
            line.map(|line| cx.new(|cx| TextField::new(&line, cx).with_placeholder("60, usual")));
        let mut events = vec![cx.subscribe(&name, move |view, field, _: &FieldEvent, cx| {
            let typed = field.read(cx).text().trim().to_owned();
            view.tile_named(id, &typed, cx);
        })];
        events.extend(line.as_ref().map(|line| {
            cx.subscribe(line, move |view, field, _: &FieldEvent, cx| {
                let typed = field.read(cx).text().to_owned(); // read while it is changed
                view.line_typed(id, &typed, cx);
            })
        }));
        if words {
            name.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.pick(Some(id), cx);
        if let Some(edit) = self.edit_mut() {
            edit.side = Side::Tile(TileForm {
                tile: id,
                name,
                line,
                _events: events,
            });
        }
        cx.notify();
    }

    fn tile_named(&mut self, id: u32, typed: &str, cx: &mut Context<Self>) {
        let shown = self
            .open
            .as_ref()
            .and_then(|open| open.board.tile(id)?.shown());
        let own = shown
            .and_then(|shown| self.question(shown.question, cx))
            .is_none_or(|question| *question.name != *typed);
        self.change(
            |board| {
                board.saying(id, typed).changing(id, |shown| Shown {
                    // Nothing typed, or the question's own: it follows that.
                    name: (own && !typed.is_empty()).then(|| typed.into()),
                    ..shown
                })
            },
            Some(Typing::Tile(id)),
            cx,
        );
    }

    pub(super) fn open_swap(&mut self, tile: u32, window: &mut Window, cx: &mut Context<Self>) {
        let find = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Search questions")
        });
        let events = cx.subscribe(&find, |_, _, _: &FieldEvent, cx| cx.notify());
        find.read(cx).focus_handle(cx).focus(window, cx);
        if let Some(edit) = self.edit_mut() {
            edit.side = Side::Swap {
                tile,
                find,
                _events: events,
            };
        }
        cx.notify();
    }

    /// Another question in a tile's place: its size and what the filters
    /// fill in stay, what was said of the old one goes.
    fn swap(&mut self, tile: u32, question: i64, window: &mut Window, cx: &mut Context<Self>) {
        let chart = self.question(question, cx).map_or_default(|q| q.look.chart);
        self.change(|board| board.instead(tile, question, chart), None, cx);
        self.open_tile(tile, window, cx);
        self.keep(
            |_, _| Ok(()),
            |view, _, cx| {
                view.redraw(cx);
                view.read(cx);
            },
            cx,
        );
    }

    /// Filters: the `at`th, its name and start ready to change.
    pub(super) fn open_filter(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let filter = self
            .open
            .as_ref()
            .and_then(|open| open.board.filters.get(at));
        let made = filter.map(|filter| {
            let starts = match filter.accepts {
                Accepts::Date => "30 days ago",
                _ => "Any",
            };
            (
                cx.new(|cx| TextField::new(&filter.called, cx)),
                cx.new(|cx| TextField::new(&filter.starts, cx).with_placeholder(starts)),
            )
        });
        let events = made.as_ref().map_or_default(|(called, starts)| {
            vec![
                cx.subscribe(called, move |view, field, _: &FieldEvent, cx| {
                    let typed = field.read(cx).text().trim().to_owned();
                    if !typed.is_empty() {
                        let said = |f: Blank| Blank {
                            called: typed.into(),
                            ..f
                        };
                        view.change_filter(at, said, Typing::Called(at), cx);
                    }
                }),
                cx.subscribe(starts, move |view, field, _: &FieldEvent, cx| {
                    let typed = field.read(cx).text().trim().to_owned();
                    let said = |f: Blank| Blank {
                        starts: typed.into(),
                        ..f
                    };
                    view.change_filter(at, said, Typing::Starts(at), cx);
                }),
            ]
        });
        if filter_is_new(made.as_ref(), cx)
            && let Some((called, _)) = &made
        {
            called.read(cx).focus_handle(cx).focus(window, cx);
        }
        if let Some(edit) = self.edit_mut() {
            edit.side = Side::Filters(FilterForm {
                at,
                fields: made,
                _events: events,
            });
        }
        cx.notify();
    }

    fn change_filter(
        &mut self,
        at: usize,
        change: impl FnOnce(Blank) -> Blank,
        typing: Typing,
        cx: &mut Context<Self>,
    ) {
        self.change(
            |mut board| {
                if let Some(filter) = board.filters.get_mut(at) {
                    *filter = change(std::mem::take(filter));
                }
                board
            },
            Some(typing),
            cx,
        );
    }

    /// What the filter shown fills in on tile `tile`.
    pub(super) fn fill(&mut self, tile: u32, onto: Option<Fed>, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.pop = None;
        let Some(filter) = open.filter_shown().map(|filter| filter.name.clone()) else {
            return; // the tile's own copy above: it outlives the filter
        };
        self.change(
            |board| board.changing(tile, |shown| shown.filling(&filter, onto)),
            None,
            cx,
        );
        self.read(cx);
    }

    // ---- Drawing ----

    pub(super) fn side(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let edit = open.edit.as_ref();
        let side = match edit.map_or(&Side::None, |edit| &edit.side) {
            Side::None if self.is_full() => return None,
            Side::None => {
                let list = self.adding_side(open.adding.as_ref()?, palette, cx);
                return Some(list.w(px(SIDE)).flex_none().into_any_element());
            }
            Side::Tile(form) => self.tile_side(open, form, window, palette, cx)?,
            Side::Swap { tile, find, .. } => self.swap_side(open, *tile, find, palette, cx),
            Side::Filters(form) => self.filter_side(open, form, window, palette, cx),
        };
        Some(
            div()
                .id("dashboard-side")
                .w(px(SIDE))
                .flex_none()
                .h_full()
                .overflow_y_scroll()
                .border_l_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .child(side)
                .into_any_element(),
        )
    }

    fn side_head(
        title: &'static str,
        beside: Option<Div>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(div().flex_1().min_w_0().semibold().child(title))
            .children(beside)
            .child(
                icon_button("side-close", Icon::Close, palette.muted, palette).on_click(
                    cx.listener(|view, _, window, cx| {
                        if let Some(edit) = view.edit_mut() {
                            edit.side = Side::None;
                        }
                        view.focus.focus(window, cx);
                        cx.notify();
                    }),
                ),
            )
    }

    fn tile_side(
        &self,
        open: &Open,
        form: &TileForm,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let tile = open.board.tile(form.tile)?;
        let panel = div().p(px(S4)).flex().flex_col().gap(px(S4));
        let (head, label) = match &tile.shows {
            Shows::Heading(_) => ("This heading", "It says"),
            Shows::Text(_) => ("This text", "It says"),
            Shows::Question(_) => ("This tile", "Name on this dashboard"),
        };
        let panel = panel
            .child(Self::side_head(head, None, palette, cx))
            .child(labelled(label, &form.name));
        let panel = panel.children(Self::which_tab(open, tile, palette, cx));
        let Some(shown) = tile.shown() else {
            return Some(panel);
        };
        let look = self.look_of(shown, cx);
        let lined = matches!(
            look.chart,
            Chart::Columns | Chart::Line | Chart::Area | Chart::Goal
        );
        let line = form.line.as_ref().filter(|_| lined).map(|line| {
            let label = if look.chart == Chart::Goal {
                "The goal"
            } else {
                "A line at"
            };
            labelled(label, line)
        });
        Some(
            panel
                .children(Self::shown_as(open, tile, &look, palette, cx))
                .children(line)
                .children(Self::turned(open, tile, &look, palette, cx))
                .children(self.own_filters(open, tile, shown, window, palette, cx))
                .child(Self::hides(tile.id, shown.hide_empty, palette, cx))
                .child(Self::tile_foot(tile.id, shown.question, palette, cx)),
        )
    }

    /// How a pivot table on it is turned.
    fn turned(
        open: &Open,
        tile: &Tile,
        look: &Look,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let Answer::Read(read) = &open.answer(tile.id)?.answer else {
            return None;
        };
        if look.chart != Chart::Pivot {
            return None;
        }
        let id = tile.id;
        charts::turning(
            &read.listed,
            &look.turn,
            palette,
            cx,
            move |view: &mut Self, what, cx| {
                let change = |look: Look| Look {
                    turn: what.on(look.turn),
                    ..look
                };
                view.change_look(id, change, None, cx);
                view.read(cx);
            },
        )
    }

    /// The charts these rows suit, the one drawn ringed.
    fn shown_as(
        open: &Open,
        tile: &Tile,
        look: &Look,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let Answer::Read(read) = &open.answer(tile.id)?.answer else {
            return None;
        };
        let id = tile.id;
        let charts = read.listed.likely(look.chart).collect::<Vec<_>>();
        let one = |chart: Chart| {
            let on = chart == look.chart;
            let ink = if on { palette.accent } else { palette.muted };
            div()
                .id(chart.key())
                .debug_selector(move || format!("tile-chart-{}", chart.key()))
                .flex_1()
                .min_w_0()
                .h(px(54.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(S1))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(if on { palette.accent } else { palette.border }))
                .bg(rgb(if on { palette.chip } else { palette.raised }))
                .cursor_pointer()
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                .small()
                .child(icon(chart_icon(chart), ICON, ink))
                .child(match chart {
                    Chart::Stacked => "Stacked",
                    Chart::Pivot => "Pivot",
                    _ => chart.name(),
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.change_look(id, |look| Look { chart, ..look }, None, cx);
                    // The period before may be asked for now.
                    view.read(cx);
                }))
        };
        let rows = charts.chunks(4).map(|four| {
            div()
                .flex()
                .gap(px(S2))
                .children(four.iter().copied().map(one))
                // The last row keeps the others' widths.
                .children((four.len()..4).map(|_| div().flex_1()))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(TIGHT))
                .child(div().medium().child("Shown as"))
                .children(rows),
        )
    }

    /// The question's filters: those the dashboard fills in, and what the
    /// others hold on this tile.
    fn own_filters(
        &self,
        open: &Open,
        tile: &Tile,
        shown: &Shown,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let sheet = self.sheet_of((&open.board, &open.values, open.by), shown, None, cx)?;
        // Its own: what a filter over a column adds is the dashboard's.
        let asks = self.asks_of(shown.question)?;
        let blanks: Vec<&Blank> = asks.blanks.iter().filter(|b| b.changes).collect();
        if blanks.is_empty() {
            return None;
        }
        let from_here = |blank: &Blank| {
            let mut filters = open.board.filters.iter();
            filters.any(|f| {
                let filled = shown.filled(f, &asks.blanks);
                filled.is_some_and(|filled| filled.name == blank.name)
            })
        };
        let id = tile.id;
        let rows = blanks.iter().map(|blank| {
            let name = &blank.name;
            let row = div()
                .min_h(px(CONTROL))
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(blank.called.to_string()),
                );
            if from_here(blank) {
                return row.child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("From the dashboard"),
                );
            }
            // The press's own copy of the name.
            let pressed = name.clone();
            let said = value_said(blank, &sheet.value(blank), crate::shell::questions::today());
            row.child(
                div()
                    .relative()
                    .child(
                        Button::new(gpui::SharedString::from(format!("own-{name}")), said)
                            .menu()
                            .render(palette)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.pick_value(Some(id), &pressed, window, cx);
                            })),
                    )
                    .children(self.pop(
                        |pop| {
                            matches!(pop, Pop::Value(p) if p.tile == Some(id) && p.blank == *name)
                        },
                        window,
                        palette,
                        cx,
                    )),
            )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(div().medium().child("Its own filters"))
                .children(rows),
        )
    }

    fn hides(id: u32, on: bool, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().medium().child("Hide when empty"))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("The space closes up"),
                    ),
            )
            .child(segmented(
                palette,
                "tile-hides",
                [(true, "On", None), (false, "Off", None)],
                on,
                cx,
                move |view: &mut Self, hide_empty, _, cx| {
                    let hides = |shown| Shown {
                        hide_empty,
                        ..shown
                    };
                    view.change(|board| board.changing(id, hides), None, cx);
                },
            ))
    }

    fn tile_foot(id: u32, question: i64, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .pt(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(div().small().text_color(rgb(palette.muted)).child(
                "These change this tile only. The question stays as it is, here and on other dashboards.",
            ))
            .child(
                div()
                    .flex()
                    .gap(px(S1))
                    .child(
                        Button::new("tile-question", "Edit the question")
                            .kind(Kind::Quiet)
                            .icon(Icon::Question)
                            .render(palette)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(DashboardsEvent::Question(question, true));
                            })),
                    )
                    .child(
                        Button::new("tile-swap", "Swap it")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_swap(id, window, cx);
                            })),
                    ),
            )
    }

    fn swap_side(
        &self,
        open: &Open,
        tile: u32,
        find: &Entity<TextField>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let typed = find.read(cx).text().trim();
        let there = open.board.questions();
        let questions = self.questions.read(cx).all().iter();
        let rows = questions
            .filter(|q| !there.contains(&q.id) && holds(&q.name, typed))
            .map(|question| {
                let id = question.id;
                question_row(
                    ("swap", id.unsigned_abs()),
                    &question.name,
                    question.look.chart,
                    palette,
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.swap(tile, id, window, cx);
                }))
            })
            .collect::<Vec<_>>();
        let none = rows.is_empty();
        div()
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(Self::side_head("Swap for", None, palette, cx))
            // An entity handle is a cheap reference.
            .child(find.clone())
            .child(
                div()
                    .pt(px(S1))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(if none {
                        "No other question holds that."
                    } else {
                        "It keeps its place, size and filters"
                    }),
            )
            .children(rows)
    }

    fn filter_side(
        &self,
        open: &Open,
        form: &FilterForm,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let add = div()
            .relative()
            .child(
                Button::new("filter-add", "Add")
                    .kind(Kind::Quiet)
                    .icon(Icon::Plus)
                    .small()
                    .render(palette)
                    .debug_selector(|| "filter-add".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.open_add(window, cx);
                    })),
            )
            .children(self.pop(|pop| matches!(pop, Pop::Add { .. }), window, palette, cx));
        let names = open.board.filters.iter().enumerate().map(|(at, filter)| {
            let on = at == form.at;
            div()
                .id(("filter", at))
                .h(px(CONTROL - 2.))
                .px(px(S3))
                .flex()
                .items_center()
                .rounded(px(RADIUS))
                .cursor_pointer()
                .bg(rgb(if on { palette.chip } else { palette.hover_side }))
                .when(on, |d| d.medium().text_color(rgb(palette.chip_text)))
                .child(filter.called.to_string())
                .on_click(cx.listener(move |view, _, window, cx| view.open_filter(at, window, cx)))
        });
        let title = if open.board.filters.is_empty() {
            "One filter over many tiles: a date they all start from, a country they all keep to."
        } else {
            ""
        };
        div()
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(Self::side_head("Filters", Some(add), palette, cx))
            .when(!title.is_empty(), |d| {
                d.child(div().text_color(rgb(palette.muted)).child(title))
            })
            .when(!open.board.filters.is_empty(), |d| {
                d.child(div().flex().flex_wrap().gap(px(S2)).children(names))
            })
            .children(self.filter_form(open, form, palette, cx))
    }

    fn filter_form(
        &self,
        open: &Open,
        form: &FilterForm,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let filter = open.board.filters.get(form.at)?;
        let (called, starts) = form.fields.as_ref()?;
        let (listen, all) = self.listening(open, &filter.name);
        // The press's own copy of the name.
        let name = filter.name.clone();
        let muted = || div().small().text_color(rgb(palette.muted));
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(S4))
                .child(labelled("Name", called))
                .child(
                    labelled("Starts at", starts).when(filter.accepts == Accepts::Date, |d| {
                        d.child(muted().child("A date, or \u{201c}30 days ago\u{201d}"))
                    }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(S1))
                        .child(div().medium().child("Goes to"))
                        .child(muted().child(match &filter.from {
                            Some(from) => format!(
                                "Every question with a filter called :{name}, or whose rows have {from} or point at the same. Change it on the tile."
                            ),
                            None => format!(
                                "Every question with a filter called :{name}, and the columns picked on the tiles."
                            ),
                        })),
                )
                .child(
                    div()
                        .pt(px(S3))
                        .border_t_1()
                        .border_color(rgb(palette.line))
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(S2))
                        .child(muted().child(format!(
                            "{listen} of {} to it. One that can\u{2019}t shows everything, and says so.",
                            count(u64::try_from(all).unwrap_or(u64::MAX), "tile listens", "tiles listen"),
                        )))
                        .child(
                            Button::new("filter-off", "Remove this filter")
                                .kind(Kind::Quiet)
                                .icon(Icon::Trash)
                                .render(palette)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    let off = |board: Board| board.without_filter(&name);
                                    view.change(off, None, cx);
                                    view.open_filter(0, window, cx);
                                    view.read(cx);
                                })),
                        ),
                ),
        )
    }
}

/// A filter just added has its name to be typed.
fn filter_is_new(fields: Option<&(Entity<TextField>, Entity<TextField>)>, cx: &gpui::App) -> bool {
    let called =
        |field: &Entity<TextField>| matches!(field.read(cx).text(), "Since" | "Choice" | "Value");
    fields.is_some_and(|(name, starts)| called(name) && starts.read(cx).text().is_empty())
}

/// A question in a list, by how it is drawn.
pub(super) fn question_row(
    id: impl Into<gpui::ElementId>,
    name: &str,
    chart: Chart,
    palette: &Palette,
) -> Stateful<Div> {
    list_row(palette)
        .id(id)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover_side)))
        .child(icon(chart_icon(chart), ICON, palette.quiet_ink))
        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
}

/// What a tile's chip says of the filter shown: it is filled in, or it
/// isn't yet.
pub(super) fn listens_chip(
    id: u32,
    heard: Option<String>,
    called: &str,
    palette: &Palette,
) -> Stateful<Div> {
    let chip = div()
        .id(("listens", id))
        .debug_selector(move || format!("listens-{id}"))
        .h(px(CONTROL - 2.))
        .px(px(S2))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(TIGHT))
        .rounded(px(RADIUS))
        .border_1()
        .cursor_pointer();
    match heard {
        Some(heard) => chip
            .bg(rgb(palette.chip))
            .border_color(rgb(palette.chip))
            .text_color(rgb(palette.chip_text))
            .child(icon(Icon::Check, ICON_SMALL, palette.chip_text))
            .child(heard),
        None => chip
            .border_dashed()
            .border_color(rgb(palette.strong))
            .text_color(rgb(palette.muted))
            .hover(|s| s.bg(rgb(palette.hover)))
            .child(icon(Icon::Plus, ICON_SMALL, palette.muted))
            .child(format!("Choose what {called} fills in")),
    }
}
