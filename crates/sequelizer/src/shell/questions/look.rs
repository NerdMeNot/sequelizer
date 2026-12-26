//! "Shown as": every chart, those these rows fit first, and what is said
//! over one: what stands out, a line, the period before. Each change is
//! drawn at once from the rows already here.

use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement, Styled, Subscription, Window,
    div, prelude::*, px, rgb,
};
use sequelizer_engine::chart::{Chart, Look, Rows, line_typed, number};

use super::list::chart_icon;
use super::page::section;
use super::{Answer, Open, Questions, Side, today};
use crate::assets::Icon;
use crate::charts::turning;
use crate::field::{FieldEvent, TextField};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{icon, icon_button, segmented};
use crate::units::figure;

pub(super) struct LookForm {
    above: Entity<TextField>,
    line: Entity<TextField>,
    /// The question starts from a date, so there is a period before.
    looks_back: bool,
    _events: [Subscription; 2],
}

/// What stands out above, and the line drawn.
type Typed = (Option<f64>, Option<(f64, Box<str>)>);

impl Questions {
    pub(super) fn open_look(&mut self, cx: &mut Context<Self>) {
        let source = &self.source;
        let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
        let Some(open) = &mut self.open else {
            return;
        };
        let look = &open.sheet.look;
        let above = look.stands_above.map_or_default(figure);
        let line = look.line.as_ref().map_or_default(|(at, said)| {
            if said.is_empty() {
                figure(*at)
            } else {
                format!("{}, {said}", figure(*at))
            }
        });
        let looks_back = open
            .sheet
            .before(source.dialect, &source.catalog, &path, today())
            .is_some();
        let above = cx.new(|cx| TextField::new(&above, cx).with_placeholder("Whatever is unusual"));
        let line = cx.new(|cx| TextField::new(&line, cx).with_placeholder("60, usual"));
        let changed = |view: &mut Self, _, _: &FieldEvent, cx: &mut Context<Self>| {
            view.look_typed(cx);
        };
        let events = [cx.subscribe(&above, changed), cx.subscribe(&line, changed)];
        open.pop = None;
        open.side = Side::Look(LookForm {
            above,
            line,
            looks_back,
            _events: events,
        });
        cx.notify();
    }

    /// The boxes as they read now, once both say something.
    fn typed(form: &LookForm, cx: &App) -> Option<Typed> {
        let above = form.above.read(cx).text().trim();
        let line = form.line.read(cx).text().trim();
        let above = if above.is_empty() {
            None
        } else {
            Some(number(above)?)
        };
        let line = if line.is_empty() {
            None
        } else {
            Some(line_typed(line)?)
        };
        Some((above, line))
    }

    fn look_typed(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let Side::Look(form) = &open.side else {
            return;
        };
        // Half typed, the chart stays as it was.
        let Some((stands_above, line)) = Self::typed(form, cx) else {
            return;
        };
        let look = Look {
            stands_above,
            line,
            ..open.sheet.look.clone() // changed, then kept
        };
        if look != open.sheet.look {
            self.redraw(look, cx);
        }
    }

    fn change_look(&mut self, change: impl FnOnce(Look) -> Look, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            let look = change(open.sheet.look.clone()); // changed, then kept
            self.redraw(look, cx);
        }
    }

    pub(super) fn look_panel(
        open: &Open,
        form: &LookForm,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let read = match &open.answer {
            Answer::Read(read) => Some(Rows::new(&read.listed.columns, &read.listed.rows)),
            _ => None,
        };
        let now = open.sheet.look.chart;
        let fits = |chart: Chart| read.as_ref().is_some_and(|rows| rows.fits(chart));
        let (suited, rest): (Vec<Chart>, Vec<Chart>) =
            Chart::ALL.into_iter().partition(|chart| fits(*chart));
        let tiles = |charts: Vec<Chart>, enabled: bool| {
            div().flex().flex_col().gap(px(S2)).children(
                charts
                    .chunks(3)
                    .map(|three| {
                        div()
                            .flex()
                            .gap(px(S2))
                            .children(three.iter().map(|&chart| {
                                Self::tile(chart, chart == now, enabled, palette, cx)
                            }))
                            // The last row keeps the others' widths.
                            .children((three.len()..3).map(|_| div().flex_1()))
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let said = |words: String| div().small().text_color(rgb(palette.muted)).child(words);
        let what = read.as_ref().map_or_else(
            || "Once there are rows".to_owned(),
            |rows| format!("Fits these rows: {}", rows.said()),
        );
        div()
            .child(
                section("Shown as", palette)
                    .relative()
                    .child(
                        div().absolute().top(px(S3)).right(px(S3)).child(
                            icon_button("look-close", Icon::Close, palette.muted, palette)
                                .on_click(cx.listener(|view, _, _, cx| view.facts(cx))),
                        ),
                    )
                    .child(said(what))
                    .child(tiles(suited, true))
                    .when(!rest.is_empty(), |d| {
                        d.child(said("Needs something else in the query".to_owned()).pt(px(S1)))
                            .child(tiles(rest, false))
                    }),
            )
            .child(Self::over(open, form, palette, cx))
            .into_any_element()
    }

    /// What is said over the chart picked: what stands out, a line, the
    /// period before.
    fn over(open: &Open, form: &LookForm, palette: &Palette, cx: &Context<Self>) -> gpui::Div {
        let now = open.sheet.look.chart;
        let along = matches!(now, Chart::Columns | Chart::Line | Chart::Area);
        let lined = along || now == Chart::Goal;
        div()
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S4))
            .children(match &open.answer {
                Answer::Read(read) if now == Chart::Pivot => {
                    let turn = &open.sheet.look.turn;
                    turning(
                        &read.listed,
                        turn,
                        palette,
                        cx,
                        |view: &mut Self, what, cx| {
                            view.change_look(
                                |look| Look {
                                    turn: what.on(look.turn),
                                    ..look
                                },
                                cx,
                            );
                        },
                    )
                }
                _ => None,
            })
            .when(along || now == Chart::Bars, |d| {
                d.child(labelled("Stand out above", &form.above))
            })
            .when(lined, |d| {
                d.child(labelled(
                    if now == Chart::Goal {
                        "The goal"
                    } else {
                        "Line at"
                    },
                    &form.line,
                ))
            })
            .when(along, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child("Compare with the period before")
                                .child(div().small().text_color(rgb(palette.muted)).child(
                                    if form.looks_back {
                                        "A paler line behind"
                                    } else {
                                        "Needs a filter for the date it starts from"
                                    },
                                )),
                        )
                        .when(form.looks_back, |d| {
                            d.child(on_off(
                                "look-before",
                                open.sheet.look.before,
                                palette,
                                cx,
                                |view, before, _, cx| {
                                    view.change_look(|look| Look { before, ..look }, cx);
                                },
                            ))
                        }),
                )
            })
    }

    fn tile(
        chart: Chart,
        on: bool,
        enabled: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ink = if on { palette.accent } else { palette.muted };
        let tile = div()
            .id(chart.key())
            .debug_selector(move || format!("chart-{}", chart.key()))
            .flex_1()
            .min_w_0()
            .h(px(60.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(S1))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(if on { palette.accent } else { palette.border }))
            .small()
            .child(icon(chart_icon(chart), 16., ink))
            .child(div().text_center().child(match chart {
                Chart::Stacked => "Stacked",
                Chart::Pivot => "Pivot",
                _ => chart.name(),
            }));
        if enabled {
            tile.bg(rgb(if on { palette.chip } else { palette.raised }))
                .cursor_pointer()
                .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.change_look(|look| Look { chart, ..look }, cx);
                }))
                .into_any_element()
        } else {
            tile.opacity(0.45)
                .tooltip(crate::ui::tip(chart.needs(), None))
                .into_any_element()
        }
    }
}

/// A box under its label.
pub(in crate::shell) fn labelled(label: &'static str, field: &Entity<TextField>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(TIGHT))
        .child(div().medium().child(label))
        // An entity handle is a cheap reference.
        .child(field.clone())
}

/// On or Off.
pub(super) fn on_off(
    id: &'static str,
    on: bool,
    palette: &Palette,
    cx: &Context<Questions>,
    pick: impl Fn(&mut Questions, bool, &mut Window, &mut Context<Questions>) + Copy + 'static,
) -> impl IntoElement {
    segmented(
        palette,
        id,
        [(true, "On", None), (false, "Off", None)],
        on,
        cx,
        pick,
    )
}
