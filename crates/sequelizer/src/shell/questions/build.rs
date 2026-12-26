//! Making a question by picking: from which table, what is shown, which
//! rows, for each what. Every pick rewrites its SQL and answers it.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_engine::chart::Look;
use sequelizer_engine::filter::Filter;
use sequelizer_engine::question::{Against, Asks, Built, Holds, Joined, Keeps, Only};
use sequelizer_sql::build;

use super::column::Role;
use super::page::{head, trouble};
use super::pick::Pop;
use super::sheet::{Sheet, join_place};
use super::{Mode, Open, Questions};
use crate::assets::Icon;
use crate::shell::filters::{row, value_row};
use crate::shell::value::panel;
use crate::theme::Palette;
use crate::theme::size::{CONTROL, ICON_SMALL, PAGE, RADIUS, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};

/// The rows' labels.
const LABEL: f32 = 88.;

impl Questions {
    /// Starts one from table `name`, counting its rows, less those the
    /// team leaves out.
    pub(in crate::shell) fn build_from(
        &mut self,
        name: &Name,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choosing = None;
        let meaning = self.meaning.as_ref().and_then(gpui::WeakEntity::upgrade);
        let keeps = meaning
            .as_ref()
            .and_then(|meaning| meaning.read(cx).facts_of(name))
            .map_or_default(|facts| {
                facts
                    .leave_out
                    .iter()
                    .map(|left| Keeps {
                        said: left.why.to_string().into(),
                        sql: left.keep.clone(), // the question keeps its own words
                    })
                    .collect()
            });
        let built = Built {
            keeps,
            ..Built::from(&name.schema, &name.table)
        };
        let asks = Asks {
            built: Some(built),
            ..Asks::default()
        };
        self.open = Some(Box::new(Open::new(
            Sheet::new(asks, Look::default()),
            Mode::Building,
        )));
        // The box typed into went with the dialog.
        window.focus(&self.focus, cx);
        self.change_built(|built| built, cx);
    }

    /// Changes what is built, writes its SQL again and answers it.
    pub(super) fn change_built(
        &mut self,
        change: impl FnOnce(Built) -> Built,
        cx: &mut Context<Self>,
    ) {
        let dialect = self.source.dialect;
        let path: Vec<&str> = self.source.search_path.iter().map(|s| &**s).collect();
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(built) = open.sheet.asks.built.clone() else {
            // Kept as it was, should the change not be one SQL can say.
            return;
        };
        let built = change(built);
        open.pop = None;
        match build::write(dialect, &built) {
            Some(sql) => {
                open.sheet.asks.sql = sql.into();
                open.sheet.asks.built = Some(built);
                open.sheet.read_blanks(dialect, &self.source.catalog, &path);
                self.run(cx);
            }
            None => open.trouble = Some("This can\u{2019}t be asked of this database.".into()),
        }
        cx.notify();
    }

    /// The tables a join could add, with the step to each.
    fn joinable(&self, built: &Built) -> Vec<Joined> {
        let base = self
            .source
            .catalog
            .get(&Name::new(&built.schema, &built.table));
        base.into_iter()
            .flat_map(|table| self.references(table))
            .map(|(_, join)| join)
            .filter(|join| !built.joins.contains(join))
            .collect()
    }

    pub(super) fn join_panel(
        &self,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let joins = self
            .open
            .as_ref()
            .and_then(|open| open.sheet.asks.built.as_ref())
            .map_or_default(|built| self.joinable(built));
        panel("join-pick", window, palette)
            .p(px(S1))
            .children(joins.into_iter().enumerate().map(|(at, join)| {
                let through = join.columns.join(", ");
                value_row(("join", at), join.table.to_string(), false, palette)
                    .child(
                        div()
                            .flex_none()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(format!("through {through}")),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.change_built(
                            |mut built| {
                                join_place(&mut built, &join);
                                built
                            },
                            cx,
                        );
                    }))
            }))
            .into_any_element()
    }

    pub(super) fn build_page(
        &self,
        open: &Open,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(built) = &open.sheet.asks.built else {
            return div().into_any_element();
        };
        let title = open
            .kept
            .as_ref()
            .map_or_else(|| "New question".to_owned(), |kept| kept.name.to_string());
        let said = format!(
            "From {}. It shows as you build.",
            self.source.dialect.called(&built.schema, &built.table)
        );
        let blanks = &open.sheet.asks.blanks;
        div()
            .id("build")
            .size_full()
            .overflow_y_scroll()
            .child(
                head(title, said, palette)
                    .child(
                        Button::new("see-sql", "See the SQL")
                            .icon(Icon::Code)
                            .render(palette)
                            .debug_selector(|| "see-sql".to_owned())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.start_writing(window, cx);
                            })),
                    )
                    .children(Self::keep_or_cancel(open, palette, cx)),
            )
            .children(trouble(open, palette))
            .child(self.table_row(built, window, palette, cx))
            .child(self.show_row(built, window, palette, cx))
            .child(self.only_row(built, window, palette, cx))
            .child(self.each_row(built, window, palette, cx))
            .child(
                div()
                    .px(px(PAGE))
                    .pt(px(S4))
                    .flex()
                    .flex_col()
                    .gap(px(S3))
                    .when(!blanks.is_empty(), |d| {
                        d.child(
                            div().flex().flex_wrap().gap(px(S2)).children(
                                blanks
                                    .iter()
                                    .map(|blank| self.pill(open, blank, window, palette, cx)),
                            ),
                        )
                    })
                    .child(self.answer(open, true, palette, cx)),
            )
            .into_any_element()
    }

    /// Cancel and Save, for a question being made or changed.
    pub(super) fn keep_or_cancel(
        open: &Open,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> [AnyElement; 2] {
        let blank = open.sheet.asks.sql.trim().is_empty();
        [
            Button::new("question-cancel", "Cancel")
                .kind(Kind::Quiet)
                .render(palette)
                .debug_selector(|| "question-cancel".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.cancel(cx)))
                .into_any_element(),
            Button::new("question-save", "Save")
                .kind(Kind::Primary)
                .disabled(blank)
                .render(palette)
                .debug_selector(|| "question-save".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.save(cx)))
                .into_any_element(),
        ]
    }

    fn table_row(
        &self,
        built: &Built,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let joinable = self.joinable(built);
        let words: SharedString = match joinable.as_slice() {
            [one] => format!("Join {}", one.table).into(),
            [one, two] => format!("Join {} or {}", one.table, two.table).into(),
            _ => "Join a table".into(),
        };
        build_row("From", palette)
            .child(chip(palette).child(self.source.dialect.called(&built.schema, &built.table)))
            .children(built.joins.iter().enumerate().map(|(at, join)| {
                chip(palette).child(join.table.to_string()).child(
                    without(("join-out", at), palette).on_click(cx.listener(
                        move |view, _, _, cx| {
                            view.change_built(|built| built.without_join(at), cx);
                        },
                    )),
                )
            }))
            .when(!joinable.is_empty(), |d| {
                d.child(
                    div()
                        .relative()
                        .child(
                            Button::new("add-join", words)
                                .kind(Kind::Quiet)
                                .icon(Icon::Plus)
                                .render(palette)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(open) = &mut view.open {
                                        open.pop = Some(Pop::Join);
                                    }
                                    cx.notify();
                                })),
                        )
                        .children(self.pop(|pop| matches!(pop, Pop::Join), window, palette, cx)),
                )
            })
    }

    fn show_row(
        &self,
        built: &Built,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        // Alone, how many rows is what there is to show.
        let alone = matches!(built.show.as_slice(), [one] if one.col.is_none());
        build_row("Show", palette)
            .when(built.lists_rows(), |d| {
                d.child(chip(palette).child("Every row"))
            })
            .children(built.show.iter().enumerate().map(|(at, measure)| {
                chip(palette).child(measure.says()).when(!alone, |d| {
                    d.child(without(("show-out", at), palette).on_click(cx.listener(
                        move |view, _, _, cx| {
                            view.change_built(
                                |mut built| {
                                    if at < built.show.len() {
                                        built.show.remove(at);
                                    }
                                    if built.show.is_empty() {
                                        let rows = sequelizer_engine::question::Measure::rows();
                                        built.show.push(rows);
                                    }
                                    built
                                },
                                cx,
                            );
                        },
                    )))
                })
            }))
            .child(self.adder(
                "add-show",
                "Sum, average\u{2026}",
                Role::Show,
                window,
                palette,
                cx,
            ))
    }

    fn only_row(
        &self,
        built: &Built,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        build_row("Only where", palette)
            .children(built.keeps.iter().enumerate().map(|(at, keep)| {
                chip(palette)
                    .text_color(rgb(palette.muted))
                    .child(
                        div()
                            .max_w(px(280.))
                            .truncate()
                            .child(keep.said.to_string()),
                    )
                    .child(without(("keep-out", at), palette).on_click(cx.listener(
                        move |view, _, _, cx| {
                            view.change_built(
                                |mut built| {
                                    if at < built.keeps.len() {
                                        built.keeps.remove(at);
                                    }
                                    built
                                },
                                cx,
                            );
                        },
                    )))
            }))
            .children(built.only.iter().enumerate().map(|(at, only)| {
                only_chip(only, palette).child(without(("only-out", at), palette).on_click(
                    cx.listener(move |view, _, _, cx| {
                        view.change_built(
                            |mut built| {
                                if at < built.only.len() {
                                    built.only.remove(at);
                                }
                                built
                            },
                            cx,
                        );
                    }),
                ))
            }))
            .child(self.adder("add-only", "Filter", Role::Only, window, palette, cx))
    }

    fn each_row(
        &self,
        built: &Built,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        build_row("For each", palette)
            .children(built.each.iter().enumerate().map(|(at, each)| {
                chip(palette)
                    .child(each.says())
                    .child(without(("each-out", at), palette).on_click(cx.listener(
                        move |view, _, _, cx| {
                            view.change_built(
                                |mut built| {
                                    if at < built.each.len() {
                                        built.each.remove(at);
                                    }
                                    built
                                },
                                cx,
                            );
                        },
                    )))
            }))
            .child(self.adder("add-each", "Group", Role::Each, window, palette, cx))
    }
}

/// A condition: asked each time in the accent, with the filter's name.
fn only_chip(only: &Only, palette: &Palette) -> Div {
    match &only.holds {
        Holds::Asked(against, name) => chip(palette)
            .bg(rgb(palette.chip))
            .text_color(rgb(palette.chip_text))
            .child(format!(
                "{} {}",
                only.col.name,
                match against {
                    Against::From => "from",
                    Against::Is => "is",
                }
            ))
            .child(div().semibold().child(name.to_string())),
        Holds::Fixed(test) => {
            let filter = Filter {
                // Its words are made from the filter's own parts.
                column: only.col.name.clone(),
                type_name: only.col.type_name.clone(),
                test: test.clone(),
            };
            chip(palette).child(div().max_w(px(280.)).truncate().child(filter.describe()))
        }
    }
}

fn build_row(label: &'static str, palette: &Palette) -> Div {
    div()
        .px(px(PAGE))
        .py(px(S2))
        .min_h(px(44.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(S2))
        .border_b_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .flex_none()
                .w(px(LABEL))
                .text_color(rgb(palette.muted))
                .child(label),
        )
}

fn chip(palette: &Palette) -> Div {
    row()
        .h(px(CONTROL))
        .gap(px(TIGHT))
        .rounded(px(RADIUS))
        .bg(rgb(palette.hover_side))
}

/// The × at a chip's end.
fn without(id: impl Into<gpui::ElementId>, palette: &Palette) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .opacity(0.7)
        .hover(|s| s.opacity(1.))
        .child(icon(Icon::Close, ICON_SMALL, palette.muted))
}
