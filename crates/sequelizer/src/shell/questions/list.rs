//! The list beside the rail (the search, the library, the folders), the
//! page of all questions or one folder's, and how a new one starts.

use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, IntoElement, ParentElement, SharedString,
    Styled, Window, div, prelude::*, px, rgb, rgba, uniform_list,
};
use sequelizer_engine::chart::Chart;
use sequelizer_store::Question;

use super::page::head;
use super::{Choosing, Questions, QuestionsEvent, Shelf};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::shell::filters::holds;
use crate::shell::flat::{list_heading, list_row, nothing};
use crate::theme::Palette;
use crate::theme::size::{CARD_HEAD, CONTROL, ICON, PAGE, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon, icon_button, popover_shadow, tip};
use crate::units;

/// A question's row on its page.
const QUESTION_ROW: f32 = 42.;
/// The columns after its name.
const SHOWN_AS: f32 = 110.;
const FILTERS: f32 = 150.;
const CAME: f32 = 130.;
const BOARDS: f32 = 112.;
const RAN: f32 = 96.;
/// The most tables listed to start from: more are found by typing.
const TABLES: usize = 60;

/// What a chart is drawn beside.
pub(in crate::shell) const fn chart_icon(chart: Chart) -> Icon {
    match chart {
        Chart::Columns | Chart::Stacked => Icon::Bars,
        Chart::Line => Icon::Line,
        Chart::Area => Icon::Trend,
        Chart::Figure => Icon::Hash,
        Chart::Goal => Icon::Flag,
        Chart::Table => Icon::Table,
        Chart::Bars => Icon::BarsAcross,
        Chart::Share => Icon::Slice,
        Chart::Heatmap => Icon::Cells,
        Chart::Scatter => Icon::Scatter,
        Chart::Funnel => Icon::Funnel,
    }
}

impl Questions {
    /// The questions the search finds, or the shelf's.
    pub(super) fn found(&self, cx: &App) -> Vec<&Question> {
        let typed = self.search.read(cx).text().trim();
        self.list
            .iter()
            .filter(|q| {
                if !typed.is_empty() {
                    return holds(&q.name, typed) || holds(&q.answers, typed);
                }
                match &self.shelf {
                    Shelf::All => true,
                    Shelf::Starred => q.starred,
                    Shelf::Folder(folder) => q.folder == *folder,
                }
            })
            .collect()
    }

    /// "+", or "New question": how it is made is picked first.
    pub(super) fn choose_new(&mut self, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|open| open.changing()) {
            return;
        }
        self.choosing = Some(Choosing::How);
        cx.notify();
    }

    pub(super) fn choose_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let find = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Find a table")
        });
        let events = cx.subscribe_in(
            &find,
            window,
            |view, find, event: &FieldEvent, window, cx| {
                if let FieldEvent::Submit = event {
                    let typed = find.read(cx).text().trim();
                    let first = view.tables(typed).next().cloned();
                    if let Some(name) = first {
                        view.build_from(&name, window, cx);
                    }
                }
                cx.notify();
            },
        );
        find.read(cx).focus_handle(cx).focus(window, cx);
        self.choosing = Some(Choosing::Table {
            find,
            _events: events,
        });
        cx.notify();
    }

    /// The tables that hold `typed` in their name, most used first.
    fn tables<'a>(&'a self, typed: &'a str) -> impl Iterator<Item = &'a sequelizer_context::Name> {
        let mut tables: Vec<_> = self.source.catalog.tables().iter().collect();
        tables.sort_by_key(|table| std::cmp::Reverse((table.uses, table.row_estimate)));
        tables
            .into_iter()
            .map(|table| &table.name)
            .filter(move |name| holds(&name.table, typed) || holds(&name.schema, typed))
    }

    // ---- Beside the rail ----

    pub(super) fn shelves(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let line = |id: SharedString, which: Icon, words: String, count: usize, to: Shelf| {
            let on = self.shelf == to && self.search.read(cx).text().is_empty();
            list_row(palette)
                .id(id)
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(palette.selection)).medium())
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
                .child(icon(which, ICON, palette.rail_ink))
                .child(div().flex_1().min_w_0().truncate().child(words))
                .child(
                    div()
                        .flex_none()
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(count.to_string()),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    if view.open.as_ref().is_some_and(|open| open.changing()) {
                        return;
                    }
                    // The press can come again: the shelf stays its own.
                    view.show_shelf(to.clone(), cx);
                }))
        };
        let folders = self.folders();
        let starred = self.list.iter().filter(|q| q.starred).count();
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(rgb(palette.tree_text))
            .child(
                div()
                    .flex_none()
                    .px(px(S2))
                    .pt(px(S2))
                    .pb(px(S1))
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    // An entity handle is a cheap reference.
                    .child(div().flex_1().min_w_0().child(self.search.clone()))
                    .child(
                        icon_button("question-new", Icon::Plus, palette.muted, palette)
                            .tooltip(tip("New question", None))
                            .on_click(cx.listener(|view, _, _, cx| view.choose_new(cx))),
                    ),
            )
            .child(
                div()
                    .id("question-shelves")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(S2))
                    .child(list_heading("Library", palette))
                    .child(line(
                        "shelf-all".into(),
                        Icon::Question,
                        "All questions".to_owned(),
                        self.list.len(),
                        Shelf::All,
                    ))
                    .child(line(
                        "shelf-starred".into(),
                        Icon::Star,
                        "Starred".to_owned(),
                        starred,
                        Shelf::Starred,
                    ))
                    .when(!folders.is_empty(), |d| {
                        d.child(list_heading("Folders", palette)).children(
                            folders.into_iter().enumerate().map(|(at, (name, count))| {
                                line(
                                    format!("shelf-{at}").into(),
                                    Icon::Folder,
                                    name.to_string(),
                                    count,
                                    Shelf::Folder(name),
                                )
                            }),
                        )
                    }),
            )
            .into_any_element()
    }

    // ---- The page of many ----

    pub(super) fn shelf_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let found = self.found(cx);
        let typed = self.search.read(cx).text().trim();
        let (title, said) = if typed.is_empty() {
            match &self.shelf {
                Shelf::All => (
                    "All questions".to_owned(),
                    "Queries worth keeping. Open one, set its filters, see the answer.".to_owned(),
                ),
                Shelf::Starred => (
                    "Starred".to_owned(),
                    "The ones you come back to.".to_owned(),
                ),
                Shelf::Folder(name) => (name.to_string(), counted(found.len())),
            }
        } else {
            (format!("\u{201c}{typed}\u{201d}"), counted(found.len()))
        };
        let empty = if self.unavailable {
            Some(nothing(
                "Questions can\u{2019}t be read".to_owned(),
                "Sequelizer couldn\u{2019}t open its own file on this Mac, so nothing can be kept.",
                palette,
            ))
        } else if !found.is_empty() {
            None
        } else if self.list.is_empty() {
            Some(nothing(
                "No questions yet".to_owned(),
                "A question is a query worth keeping, with filters to fill in and a chart. \
                 Make one from a table, or save one from Query or a conversation.",
                palette,
            ))
        } else if typed.is_empty() {
            Some(nothing(
                "Nothing starred yet".to_owned(),
                "Star a question from its \u{22ef} menu and it is one press away here.",
                palette,
            ))
        } else {
            Some(nothing(
                "No question by that name".to_owned(),
                "Its name and what it answers are searched.",
                palette,
            ))
        };
        let rows: Vec<i64> = found.iter().map(|q| q.id).collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                head(title, said, palette).child(
                    Button::new("new-question", "New question")
                        .kind(Kind::Primary)
                        .icon(Icon::Plus)
                        .render(palette)
                        .debug_selector(|| "new-question".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| view.choose_new(cx))),
                ),
            )
            .child(match empty {
                Some(empty) => div().px(px(PAGE)).child(empty).into_any_element(),
                None => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(columns_head(palette))
                    .child(
                        uniform_list(
                            "questions",
                            rows.len(),
                            cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                                let palette = crate::theme::palette(cx);
                                let now = seconds(std::time::SystemTime::now());
                                rows.get(range)
                                    .unwrap_or_default()
                                    .iter()
                                    .filter_map(|id| view.list.iter().find(|q| q.id == *id))
                                    .map(|q| view.question_row(q, now, palette, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .flex_1(),
                    )
                    .into_any_element(),
            })
            .into_any_element()
    }

    fn question_row(
        &self,
        question: &Question,
        now: u64,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = question.id;
        let filters = if question.filters.is_empty() {
            "None".to_owned()
        } else {
            question.filters.join(", ")
        };
        let ran = question
            .ran_at
            .map_or_else(|| "Never".to_owned(), |at| units::ago(now, seconds(at)));
        let quiet = palette.muted;
        let boards = self
            .dashboards
            .as_ref()
            .and_then(gpui::WeakEntity::upgrade)
            .and_then(|view| {
                let on = view.read(cx).with_question(id);
                let names: Vec<&str> = on.map(|d| &*d.board.name).collect();
                (!names.is_empty()).then(|| names.join(", "))
            });
        let boards_ink = if boards.is_some() {
            palette.work_text
        } else {
            quiet
        };
        let name = question.name.to_string();
        row_line(palette)
            .id(("question", id.unsigned_abs()))
            .debug_selector(move || format!("question-{name}"))
            .h(px(QUESTION_ROW))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover)))
            .child(icon(chart_icon(question.look.chart), ICON, quiet))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .medium()
                            .child(question.name.to_string()),
                    )
                    .children(
                        question
                            .starred
                            .then(|| icon(Icon::Star, 12., palette.muted)),
                    ),
            )
            .child(cell(SHOWN_AS, question.look.chart.name().to_owned(), quiet))
            .child(cell(
                FILTERS,
                filters,
                if question.filters.is_empty() {
                    quiet
                } else {
                    palette.work_text
                },
            ))
            .child(cell(
                BOARDS,
                boards.unwrap_or_else(|| "None".to_owned()),
                boards_ink,
            ))
            .child(cell(CAME, question.came.says().to_owned(), quiet))
            .child(cell(RAN, ran, quiet).tabular().text_right())
            .on_click(cx.listener(move |view, _, _, cx| view.show(id, cx)))
            .into_any_element()
    }

    // ---- How a new one starts ----

    pub(super) fn choose(
        &self,
        choosing: &Choosing,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let inside = match choosing {
            Choosing::How => self.ways(palette, cx),
            Choosing::Table { find, .. } => self.table_list(find, palette, cx),
        };
        let title = match choosing {
            Choosing::How => "New question",
            Choosing::Table { .. } => "Pick a table",
        };
        div()
            .id("choose-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(120.))
            .bg(rgba(palette.shadow))
            .on_click(cx.listener(|view, _, _, cx| view.close(cx)))
            .child(
                div()
                    .id("choose")
                    .occlude()
                    .w(px(620.))
                    .p(px(S4 + S1))
                    .flex()
                    .flex_col()
                    .gap(px(S4))
                    .rounded(px(RADIUS_LARGE))
                    .bg(rgb(palette.work))
                    .shadow(popover_shadow(palette))
                    .text_color(rgb(palette.work_text))
                    // A press inside isn't one on the ground behind.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(div().flex_1().title().child(title))
                            .child(
                                icon_button("choose-close", Icon::Close, palette.muted, palette)
                                    .on_click(cx.listener(|view, _, _, cx| view.close(cx))),
                            ),
                    )
                    .child(inside),
            )
            .into_any_element()
    }

    fn ways(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let card = |id: &'static str, which: Icon, title: &'static str, said: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_1()
                .min_w_0()
                .p(px(S3 + S1))
                .flex()
                .flex_col()
                .gap(px(S1))
                .rounded(px(RADIUS_LARGE))
                .border_1()
                .border_color(rgb(palette.border))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .child(div().pb(px(S1)).child(icon(which, 20., palette.accent)))
                .child(div().semibold().child(title))
                .child(div().small().text_color(rgb(palette.muted)).child(said))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .flex()
                    .gap(px(S3))
                    .child(
                        card(
                            "way-table",
                            Icon::Table,
                            "Pick a table",
                            "Count, sum and group it. No SQL.",
                        )
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.choose_table(window, cx);
                        })),
                    )
                    .child(
                        card(
                            "way-sql",
                            Icon::Code,
                            "Write SQL",
                            "With filters for what changes.",
                        )
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.write_new("", window, cx);
                        })),
                    )
                    .when(self.ai_on(cx), |d| {
                        d.child(
                            card(
                                "way-ask",
                                Icon::Chat,
                                "Ask for it",
                                "Say it, check it, keep it.",
                            )
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.choosing = None;
                                cx.emit(QuestionsEvent::Ask(None));
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Or save one from anywhere you see \u{201c}Save as question\u{201d}."),
            )
            .into_any_element()
    }

    fn table_list(
        &self,
        find: &Entity<TextField>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let typed = find.read(cx).text().trim();
        let tables: Vec<_> = self.tables(typed).take(TABLES).collect();
        let none = tables.is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            // An entity handle is a cheap reference.
            .child(find.clone())
            .child(
                div()
                    .id("choose-tables")
                    .h(px(300.))
                    .overflow_y_scroll()
                    .children(tables.into_iter().enumerate().map(|(at, name)| {
                        // The press's own copy.
                        let picked = name.clone();
                        list_row(palette)
                            .id(("choose-table", at))
                            .debug_selector(move || format!("choose-table-{at}"))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(palette.hover)))
                            .child(icon(Icon::Table, ICON, palette.kinds.table))
                            .child(div().child(name.table.to_string()))
                            .child(
                                div()
                                    .small()
                                    .text_color(rgb(palette.muted))
                                    .child(name.schema.to_string()),
                            )
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.build_from(&picked, window, cx);
                            }))
                    }))
                    .when(none, |d| {
                        d.child(
                            div()
                                .p(px(S2))
                                .small()
                                .text_color(rgb(palette.muted))
                                .child("No table by that name"),
                        )
                    }),
            )
            .into_any_element()
    }
}

fn counted(count: usize) -> String {
    units::count(
        u64::try_from(count).unwrap_or(u64::MAX),
        "question",
        "questions",
    )
}

pub(super) fn seconds(at: std::time::SystemTime) -> u64 {
    // Before 1970 reads as then.
    at.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn row_line(palette: &Palette) -> gpui::Div {
    div()
        .w_full()
        .flex_none()
        .px(px(PAGE))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_b_1()
        .border_color(rgb(palette.line))
}

fn cell(width: f32, words: String, ink: u32) -> gpui::Div {
    div()
        .flex_none()
        .w(px(width))
        .truncate()
        .text_color(rgb(ink))
        .child(words)
}

fn columns_head(palette: &Palette) -> gpui::Div {
    let quiet = palette.muted;
    row_line(palette)
        .h(px(CARD_HEAD.max(CONTROL)))
        .bg(rgb(palette.stripe))
        .small()
        .medium()
        .text_color(rgb(quiet))
        .child(div().flex_none().w(px(ICON)))
        .child(div().flex_1().child("Question"))
        .child(cell(SHOWN_AS, "Shown as".to_owned(), quiet))
        .child(cell(FILTERS, "Filters".to_owned(), quiet))
        .child(cell(BOARDS, "Dashboard".to_owned(), quiet))
        .child(cell(CAME, "Came from".to_owned(), quiet))
        .child(cell(RAN, "Last run".to_owned(), quiet).text_right())
}
