//! A dashboard's page: its name and when it was read, its filters, and
//! what can be done with it; and the page when there is none.

use gpui::{
    AnyElement, Context, Div, Entity, IntoElement, ParentElement, SharedString, Stateful, Styled,
    Window, anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_engine::dashboard::Fed;
use sequelizer_engine::filter::Family;
use sequelizer_engine::question::{Accepts, Asks, Blank};

use super::edit::{Edit, Named, What};
use super::hears::{Heard, heard, read_by};
use super::{Answer, Dashboards, DashboardsEvent, Open, Pop, present};
use crate::assets::Icon;
use crate::field::TextField;
use crate::motion::Refresh;
use crate::shell::filters::{LIST, holds};
use crate::shell::flat::nothing;
use crate::shell::questions::closer::offers_panel;
use crate::shell::questions::sheet::source_of;
use crate::theme::Palette;
use crate::theme::size::{CONTROL, HAIR, ICON_SMALL, PAGE, RADIUS, S1, S2, S3, S4, S6, TIGHT};
use crate::theme::ty::{LH_HEADING, Type as _};
use crate::ui::{Button, Kind, icon, icon_button, menu_panel, menu_row, menu_rule, tip};
use crate::units;

impl Dashboards {
    pub(super) fn dashboard_page(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let head = match &open.edit {
            Some(edit) => Self::edit_head(open, edit, palette, cx),
            None => self.head(open, window, palette, cx),
        };
        // The head keeps its whole width: a panel beside the board never
        // squeezes the filters.
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(head)
            .children(self.pop(|pop| matches!(pop, Pop::Offers(..)), window, palette, cx))
            .children(open.trouble.as_ref().map(|why| {
                div()
                    .flex_none()
                    .px(px(PAGE))
                    .pb(px(S2))
                    .text_color(rgb(palette.danger))
                    .child(why.clone()) // a cheap shared string
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .children(self.tab_strip(open, window, palette, cx))
                            .child(self.board(open, window, palette, cx)),
                    )
                    .children(self.side(open, window, palette, cx).map(|side| {
                        div()
                            .flex_none()
                            .h_full()
                            .border_t_1()
                            .border_color(rgb(palette.border))
                            .child(side)
                    })),
            )
            .into_any_element()
    }

    /// The name over a line about it, with room for buttons at the right.
    fn titled(name: AnyElement, said: String, palette: &Palette) -> Div {
        div()
            .flex_none()
            .px(px(PAGE))
            .pt(px(S4))
            .pb(px(S3))
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(name)
                    .child(div().truncate().text_color(rgb(palette.muted)).child(said)),
            )
    }

    fn head(&self, open: &Open, window: &Window, palette: &Palette, cx: &Context<Self>) -> Div {
        let asks = open.board.tiles.iter().any(|tile| tile.shown().is_some());
        let every = open.every.as_ref().map(|(minutes, _)| *minutes);
        let said = match (&open.reading, open.read_at()) {
            _ if !asks => "Nothing on it asks anything yet.".to_owned(),
            (Some(_), None) => "Reading\u{2026}".to_owned(),
            (_, Some(at)) => {
                let ago = units::ago(at.elapsed().as_secs(), 0);
                every.map_or_else(
                    || format!("Read {ago}. Nothing runs until you refresh."),
                    |every| {
                        format!(
                            "Read {ago}, and again {} while it is open.",
                            present::said(every)
                        )
                    },
                )
            }
            (None, None) => "Not read yet.".to_owned(),
        };
        let name = div()
            .heading()
            .truncate()
            .child(open.board.name.to_string())
            .into_any_element();
        let filters =
            open.board.filters.iter().map(|filter| {
                let name = &filter.name;
                // The press's own copy of the name.
                let pressed = name.clone();
                let selector = format!("over-{name}");
                div()
                    .relative()
                    .child(
                        pill(SharedString::from(format!("over-{name}")), palette)
                            .debug_selector(move || selector)
                            .child(
                                div()
                                    .text_color(rgb(palette.muted))
                                    .child(filter.called.to_string()),
                            )
                            .child(
                                div().medium().tabular().truncate().child(
                                    self.reader.read(cx).said(filter, &open.values.of(filter)),
                                ),
                            )
                            .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.pick_value(None, &pressed, window, cx);
                            })),
                    )
                    .children(self.pop(
                        |pop| matches!(pop, Pop::Value(p) if p.tile.is_none() && p.blank == *name),
                        window,
                        palette,
                        cx,
                    ))
            });
        let full = self.is_full();
        Self::titled(name, said, palette)
            .children(open.is_filtered().then(|| {
                // At the start of the row, so nothing beside it moves.
                Button::new("filters-reset", "Reset")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .debug_selector(|| "filters-reset".to_owned())
                    .tooltip(tip("Every filter as the dashboard starts", None))
                    .on_click(cx.listener(|view, _, _, cx| view.reset(cx)))
            }))
            .children(self.views_pill(open, window, palette, cx))
            .children(self.by_pill(open, window, palette, cx))
            .children(filters)
            // Nothing on it to read: nothing to press.
            .children(asks.then(|| {
                Refresh::new("dashboard-refresh", "Read every tile again")
                    .busy(open.reading.is_some())
                    .on_click(cx.listener(|view, _, _, cx| view.refresh(cx)))
            }))
            .when(full, |d| {
                d.child(
                    Button::new("leave-full", "Leave full screen")
                        .keys("esc")
                        .render(palette)
                        .debug_selector(|| "leave-full".to_owned())
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.leave_full(window);
                            cx.notify();
                        })),
                )
            })
            .when(!full, |d| {
                d.child(Self::add_button(palette, cx))
                    .child(
                        Button::new("dashboard-edit", "Edit")
                            .icon(Icon::Edit)
                            .render(palette)
                            .debug_selector(|| "dashboard-edit".to_owned())
                            .on_click(cx.listener(|view, _, window, cx| view.edit(window, cx))),
                    )
                    .child(self.more_button(window, palette, cx))
            })
    }

    /// Opens the questions beside the board, to be put on it.
    fn add_button(palette: &Palette, cx: &Context<Self>) -> Stateful<Div> {
        Button::new("dashboard-add", "Add")
            .icon(Icon::Plus)
            .render(palette)
            .debug_selector(|| "dashboard-add".to_owned())
            .tooltip(tip("Put a question on this dashboard", None))
            .on_click(cx.listener(|view, _, window, cx| view.toggle_adding(window, cx)))
    }

    fn edit_head(open: &Open, edit: &Edit, palette: &Palette, cx: &Context<Self>) -> Div {
        let name = match &edit.naming {
            // An entity handle is a cheap reference.
            Some((Named::Board, field, _)) => div()
                .relative()
                .w(px(280.))
                .h(px(LH_HEADING))
                // Taller than the name: laid over it, up to the words under
                // it, which stay where they are.
                .child(
                    div()
                        .absolute()
                        .top(px(LH_HEADING - CONTROL - HAIR))
                        .left_0()
                        .right_0()
                        .child(field.clone()),
                )
                .into_any_element(),
            _ => div()
                .id("dashboard-name")
                .debug_selector(|| "dashboard-name".to_owned())
                .h(px(LH_HEADING))
                .flex()
                .items_center()
                .gap(px(S2))
                .cursor_pointer()
                .child(
                    div()
                        .heading()
                        .h(px(LH_HEADING))
                        .truncate()
                        .border_b_1()
                        .border_dashed()
                        .border_color(rgb(palette.strong))
                        .child(open.board.name.to_string()),
                )
                .child(icon(Icon::Edit, ICON_SMALL + 2., palette.muted))
                .on_click(cx.listener(|view, _, window, cx| view.name_it(window, cx)))
                .into_any_element(),
        };
        let said = "Drag to move, pull a corner to resize. No query runs.".to_owned();
        Self::titled(name, said, palette)
            .when(open.id.is_some(), |d| {
                d.child(
                    icon_button("dashboard-delete", Icon::Trash, palette.muted, palette)
                        .tooltip(tip("Delete this dashboard\u{2026}", None))
                        .on_click(cx.listener(|view, _, window, cx| {
                            if let Some(id) = view.shown() {
                                view.ask_forget(id, window, cx);
                            }
                        })),
                )
            })
            .child(Self::add_button(palette, cx))
            .child(
                Button::new("dashboard-filters", "Filters")
                    .icon(Icon::Funnel)
                    .render(palette)
                    .debug_selector(|| "dashboard-filters".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.open_filter(0, window, cx))),
            )
            .child(
                Button::new("dashboard-undo", "Undo")
                    .kind(Kind::Quiet)
                    .icon(Icon::Back)
                    .disabled(edit.past.is_empty())
                    .render(palette)
                    .debug_selector(|| "dashboard-undo".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.undo(window, cx))),
            )
            .child(
                Button::new("dashboard-discard", "Discard")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .debug_selector(|| "dashboard-discard".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.discard(cx))),
            )
            .child(
                Button::new("dashboard-done", "Done")
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(|| "dashboard-done".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.done(cx))),
            )
    }

    /// No dashboard is open: what they are for, and how to start one.
    pub(super) fn no_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if !self.loaded {
            return div().into_any_element();
        }
        if self.unavailable {
            let why =
                "Sequelizer couldn\u{2019}t open its own file on this Mac, so nothing can be kept.";
            return div()
                .p(px(PAGE))
                .child(nothing("No dashboards here".to_owned(), why, palette))
                .into_any_element();
        }
        let page = div()
            .px(px(PAGE))
            .pt(px(S4))
            .child(div().heading().child("Dashboards"));
        if !self.list.is_empty() {
            let quiet = |words: &'static str| div().text_color(rgb(palette.muted)).child(words);
            let made = self.starting_points(palette, cx).map(|cards| {
                div()
                    .child(
                        div()
                            .pt(px(S6))
                            .pb(px(S2))
                            .child(quiet("Or make one from a table")),
                    )
                    .child(cards)
            });
            return page
                .id("dashboards-kept")
                .size_full()
                .overflow_y_scroll()
                .pb(px(PAGE))
                .child(quiet("Each is read when you open it, and when you refresh.").pb(px(S4)))
                .child(self.kept_cards(palette, cx))
                .children(made)
                .into_any_element();
        }
        let words = "On one page, with one date or country for them all. Start from a table: how \
                     many, over time and by what tells its rows apart. Keep what helps.";
        page.child(nothing(
            "Questions, side by side".to_owned(),
            words,
            palette,
        ))
        .children(self.starting_points(palette, cx))
        .child(
            div().pt(px(S3)).flex().child(
                Button::new("dashboard-first", "New dashboard")
                    .icon(Icon::Plus)
                    .render(palette)
                    .debug_selector(|| "dashboard-first".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.start_new(None, window, cx);
                    })),
            ),
        )
        .into_any_element()
    }

    /// What stands on one with nothing on it: how to begin.
    pub(super) fn empty_board(&self, open: &Open, palette: &Palette, cx: &Context<Self>) -> Div {
        let listed = open.adding.is_some();
        let (title, said) = match (listed, open.edit.is_some()) {
            (true, true) => (
                "Drag a question here",
                "Or press one in the list. It finds its own place, and you can move it after.",
            ),
            (true, false) => ("Press a question in the list", "It finds its own place."),
            (false, _) => (
                "Nothing here yet",
                "Put on a question you have, or make a new one.",
            ),
        };
        div()
            .size_full()
            .min_h(px(420.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(S3))
            .rounded(px(crate::theme::size::RADIUS_LARGE))
            .border_1()
            .border_dashed()
            .border_color(rgb(palette.strong))
            .child(div().title().child(title))
            .child(div().text_color(rgb(palette.muted)).child(said))
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .when(!listed, |d| {
                        d.child(
                            Button::new("empty-add", "Add a question")
                                .kind(Kind::Primary)
                                .icon(Icon::Plus)
                                .render(palette)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.open_adding(window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("empty-query", "Write a query")
                            .icon(Icon::Code)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.make_one(false, cx))),
                    )
                    .when(self.ai_on(cx), |d| {
                        d.child(
                            Button::new("empty-ask", "Ask for it")
                                .icon(Icon::Chat)
                                .render(palette)
                                .on_click(cx.listener(|view, _, _, cx| view.make_one(true, cx))),
                        )
                    }),
            )
    }

    // ---- The small panels ----

    /// Closes the box an answer is changed in, stopping what it asks.
    pub(in crate::shell) fn stop_reshaping(&mut self, cx: &mut Context<Self>) {
        let pop = self.open.as_ref().and_then(|open| open.pop.as_ref());
        if matches!(pop, Some(Pop::Reshape { .. })) {
            self.close_pop(cx);
        }
    }

    pub(super) fn close_pop(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.pop = None;
        }
        cx.notify();
    }

    /// The panel open, under what opened it, where `wanted` says it
    /// belongs.
    pub(super) fn pop(
        &self,
        wanted: impl Fn(&Pop) -> bool,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.open.as_ref()?;
        let panel = match open.pop.as_ref().filter(|pop| wanted(pop))? {
            // An entity handle is a cheap reference.
            Pop::Value(picking) => picking.picker.clone().into_any_element(),
            Pop::Menu(tile) => self.tile_menu(open, *tile, palette, cx)?,
            Pop::Add { find, .. } => self.add_menu(open, find, palette, cx),
            Pop::Fills(tile) => self.fills_menu(open, *tile, palette, cx)?,
            Pop::By => Self::by_menu(open, palette, cx),
            Pop::Views { name } => {
                self.views_menu(open, name.as_ref().map(|(name, _)| name), palette, cx)
            }
            Pop::More => Self::more_menu(open, palette, cx),
            Pop::Tab(tab) => Self::tab_menu(open, *tab, palette, cx),
            Pop::Reshape { words, .. } => Entity::clone(words).into_any_element(),
            Pop::Offers(_, _, offers) => offers_panel(offers, palette, cx, Self::take_offer),
        };
        let at = match &open.pop {
            Some(Pop::Offers(_, at, _)) => Some(*at),
            _ => None,
        };
        let anchor = anchored().snap_to_window();
        let anchor = at.into_iter().fold(anchor, gpui::Anchored::position);
        Some(
            div()
                .absolute()
                .top_full()
                .left_0()
                .child(crate::ui::backdrop(window, cx, Self::close_pop))
                .child(deferred(anchor.child(panel)).with_priority(1))
                .into_any_element(),
        )
    }

    fn tile_menu(
        &self,
        open: &Open,
        tile: u32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let shown = open.board.tile(tile)?.shown()?;
        let question = shown.question;
        let sql = self.asked_by(open, tile, cx)?.ok().map(|(sql, _)| sql);
        let called = SharedString::from(self.name_of(shown, cx));
        let took = open.answer(tile).and_then(|answer| match &answer.answer {
            Answer::Read(read) => Some(read.took),
            _ => None,
        });
        let about = open
            .id
            .and_then(|id| self.about(id, tile, cx))
            .map(Box::new);
        Some(
            menu_panel(palette)
                .occlude()
                .mt(px(S1))
                .when(self.ai_on(cx), |d| {
                    d.child(
                        menu_row("tile-ask", "Ask about this", None, about.is_some(), palette)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.close_pop(cx);
                                // The menu may be pressed again.
                                cx.emit(DashboardsEvent::Ask(about.clone()));
                            })),
                    )
                    .child(
                        menu_row(
                            "tile-change",
                            "Change it in words\u{2026}",
                            None,
                            true,
                            palette,
                        )
                        .debug_selector(|| "tile-change".to_owned())
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.reshape_tile(tile, window, cx);
                            },
                        )),
                    )
                })
                .child(
                    menu_row("tile-open", "Open the question", None, true, palette).on_click(
                        cx.listener(move |view, _, _, cx| {
                            view.close_pop(cx);
                            cx.emit(DashboardsEvent::Question(question, false));
                        }),
                    ),
                )
                .child(
                    menu_row("tile-query", "Open in Query", None, sql.is_some(), palette).on_click(
                        cx.listener(move |view, _, _, cx| {
                            view.close_pop(cx);
                            if let Some(sql) = sql.clone() {
                                // The menu may be pressed again.
                                cx.emit(DashboardsEvent::OpenQuery {
                                    sql,
                                    title: called.clone(),
                                    took,
                                });
                            }
                        }),
                    ),
                )
                .child(menu_rule(palette))
                .child(
                    menu_row("tile-off", "Take off this dashboard", None, true, palette)
                        .debug_selector(|| "tile-off".to_owned())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.close_pop(cx);
                            view.take_off(tile, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    /// The filters the tiles have, then a new one of a kind.
    fn add_menu(
        &self,
        open: &Open,
        find: &Entity<TextField>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let typed = find.read(cx).text().trim();
        let mut could = self.could_filter(open);
        could.retain(|(blank, _)| holds(&blank.name, typed));
        let heading = |words: &'static str| {
            div()
                .px(px(S2))
                .pt(px(S2))
                .pb(px(S1))
                .small()
                .text_color(rgb(palette.muted))
                .child(words)
        };
        let known = could.iter().map(|(blank, tiles)| {
            let name = blank.name.clone(); // the press's own copy
            let selector = format!("add-{name}");
            menu_row(
                SharedString::from(format!("add-{name}")),
                format!(":{name}"),
                None,
                true,
                palette,
            )
            .debug_selector(move || selector)
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(tiles_said(*tiles)),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                view.add_filter(Some(&name), Accepts::Text, window, cx);
            }))
        });
        let mut columns = self.could_filter_on(open);
        columns.retain(|could| holds(&format!("{}.{}", could.table, could.name), typed));
        let on = columns.iter().map(|could| {
            let source = could.source.clone(); // the press's own copy
            let selector = format!("add-on-{source}");
            menu_row(
                SharedString::from(format!("add-on-{source}")),
                could.name.to_string(),
                None,
                true,
                palette,
            )
            .debug_selector(move || selector)
            .child(div().small().text_color(rgb(palette.muted)).child(format!(
                "{}, {}",
                could.table,
                tiles_said(could.tiles)
            )))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.add_filter_on(&source, window, cx);
            }))
        });
        let kinds = [
            ("add-date", "A date", Accepts::Date),
            ("add-text", "Text or a number", Accepts::Text),
        ];
        let kinds = kinds
            .into_iter()
            .filter(|(_, label, _)| holds(label, typed));
        menu_panel(palette)
            .occlude()
            .mt(px(S1))
            .w(px(300.))
            // An entity handle is a cheap reference.
            .child(div().px(px(S2)).py(px(S1)).child(find.clone()))
            .child(menu_rule(palette))
            .child(
                div()
                    .id("add-filters")
                    .max_h(px(LIST))
                    .overflow_y_scroll()
                    .children(kinds.map(|(id, label, accepts)| {
                        menu_row(id, label, None, true, palette)
                            .debug_selector(move || id.to_owned())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.add_filter(None, accepts, window, cx);
                            }))
                    }))
                    .when(!could.is_empty(), |d| {
                        d.child(heading("Filters your tiles have")).children(known)
                    })
                    .when(!columns.is_empty(), |d| {
                        d.child(heading("Columns they read")).children(on)
                    }),
            )
            .into_any_element()
    }

    /// The columns the filter can hold tile `tile`'s rows on, `now` ticked.
    fn fills_columns(
        &self,
        (tile, asks): (u32, &Asks),
        filter: &Blank,
        now: Option<&str>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let day = filter.accepts == Accepts::Date;
        let reads = read_by(asks, &self.source);
        let columns = reads.iter().flat_map(|read| {
            let columns = read.table.columns.iter();
            columns.map(move |column| (&read.table.name, column))
        });
        let fits = |kind: &str| match Family::of(kind) {
            Family::Time => day,
            Family::Json => false,
            _ => !day,
        };
        columns
            .filter(|(_, column)| fits(&column.type_name))
            .flat_map(|(table, column)| {
                let source: Box<str> = source_of(table, &column.name).into();
                let from = (column.name.to_string(), Fed::Column(source.clone()));
                let until = format!("{}, up to then", column.name);
                let until = day.then_some((until, Fed::Until(source)));
                std::iter::once(from).chain(until)
            })
            .map(|(said, onto)| {
                let ticked = now == Some(&*said);
                let selector = format!("fills-on-{said}");
                menu_row(
                    SharedString::from(format!("fills-on-{said}")),
                    said,
                    None,
                    true,
                    palette,
                )
                .debug_selector(move || selector)
                .when(ticked, |d| {
                    d.child(icon(Icon::Check, ICON_SMALL, palette.accent))
                })
                // The menu may be pressed again.
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.fill(tile, Some(onto.clone()), cx);
                }))
            })
            .collect()
    }

    /// What the filter shown can fill in on a tile.
    fn fills_menu(
        &self,
        open: &Open,
        tile: u32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let filter = open.filter_shown()?;
        let shown = open.board.tile(tile)?.shown()?;
        let asks = self.asks_of(shown.question)?;
        let blanks = &asks.blanks;
        let heard = heard(filter, shown, asks, &self.source);
        let now = match &heard {
            Some(Heard::Blank(blank)) => Some(&blank.name),
            _ => None,
        };
        let could = blanks
            .iter()
            .filter(|blank| blank.changes && sequelizer_engine::dashboard::suits(filter, blank));
        let rows: Vec<_> = could
            .map(|blank| {
                let name = blank.name.clone(); // the press's own copy
                let ticked = now == Some(&blank.name);
                let selector = format!("fills-{name}");
                menu_row(
                    SharedString::from(format!("fills-{name}")),
                    format!(":{name}"),
                    None,
                    true,
                    palette,
                )
                .debug_selector(move || selector)
                .when(ticked, |d| {
                    d.child(icon(Icon::Check, ICON_SMALL, palette.accent))
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.fill(tile, Some(Fed::Blank(name.clone())), cx); // the menu may be pressed again
                }))
            })
            .collect();
        let said = heard.as_ref().map(Heard::said);
        let columns = self.fills_columns((tile, asks), filter, said.as_deref(), palette, cx);
        let none = rows.is_empty() && columns.is_empty();
        Some(
            menu_panel(palette)
                .occlude()
                .mt(px(S1))
                .child(
                    div()
                        .id("fills-in")
                        .max_h(px(LIST))
                        .overflow_y_scroll()
                        .children(rows)
                        .children(columns),
                )
                .when(none, |d| {
                    d.child(
                        div()
                            .p(px(S2))
                            .max_w(px(260.))
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("Its question has no filter that takes this, and no column a filter can be put on."),
                    )
                })
                .when(!none, |d| d.child(menu_rule(palette)))
                .child(
                    menu_row("fills-none", "Nothing", None, heard.is_some(), palette)
                        .debug_selector(|| "fills-none".to_owned())
                        .on_click(cx.listener(move |view, _, _, cx| view.fill(tile, None, cx))),
                )
                .into_any_element(),
        )
    }

    /// The board's ground takes what is dropped on it.
    pub(super) fn taking<E: InteractiveElement>(element: E, cx: &Context<Self>) -> E {
        element.on_drop(cx.listener(|view, _: &What, window, cx| view.dropped(window, cx)))
    }
}

fn tiles_said(tiles: usize) -> String {
    units::count(u64::try_from(tiles).unwrap_or(u64::MAX), "tile", "tiles")
}

/// A filter over the page.
pub(super) fn pill(id: SharedString, palette: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(CONTROL))
        .max_w(px(260.))
        .px(px(S2))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(TIGHT))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.strong))
        .bg(rgb(palette.work))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover)))
}

/// The space the page keeps under its last tile.
pub(super) const FOOT: f32 = S4;
