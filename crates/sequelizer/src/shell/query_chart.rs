//! A query's rows as a chart: the Chart beside Rows. It draws the rows the
//! grid already holds, and says so where there are more; nothing is read
//! again.

use std::rc::Rc;

use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::chart::{Chart, Look, PARTS, Rows};

use crate::charts::{self, Drawn, Listed, Ways};
use crate::grid::{ResultEvent, ResultGrid};
use crate::theme;
use crate::theme::size::{PAGE, S2, S3, S6};
use crate::theme::ty::Type as _;
use crate::ui::segmented;
use crate::units;

/// The most rows drawn; more than this and a chart says nothing more.
const MOST: u64 = 2_000;
/// How tall the chart is.
const CHART: f32 = 280.;

/// The rows drawn, and whether the result has more.
struct Shown {
    listed: Rc<Listed>,
    drawn: Drawn,
    more: bool,
}

pub(super) struct QueryChart {
    grid: Entity<ResultGrid>,
    /// How the person picked to draw them; until then the rows decide.
    picked: Option<Chart>,
    /// Made when first drawn, and again once the result changes.
    shown: Option<Shown>,
    /// How wide the rows are, where they are few narrow columns, all
    /// here, and a chart suits them: it is then drawn beside them.
    beside: Option<f32>,
    _events: Subscription,
}

impl QueryChart {
    pub fn new(grid: Entity<ResultGrid>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&grid, |view, _, event: &ResultEvent, cx| {
            if matches!(event, ResultEvent::Finished { .. } | ResultEvent::Changed) {
                view.shown = None;
                view.see_beside(cx);
                cx.notify();
            }
        });
        Self {
            grid,
            picked: None,
            shown: None,
            beside: None,
            _events: events,
        }
    }

    /// How wide the rows are where a chart suits them beside them.
    pub const fn suits_beside(&self) -> Option<f32> {
        self.beside
    }

    fn see_beside(&mut self, cx: &gpui::App) {
        self.beside = None;
        let grid = self.grid.read(cx);
        let narrow = grid.columns().is_some_and(|all| all.len() <= PARTS);
        // What isn't all here would be drawn as if it were.
        let whole = grid.row_count().is_some_and(|all| all <= MOST);
        let Some(width) = grid.width().filter(|_| narrow && whole) else {
            return;
        };
        self.shown = self.make(cx).filter(|shown| !shown.more);
        let suits = self.shown.as_ref().is_some_and(|Shown { listed, .. }| {
            let picks = Rows::new(&listed.columns, &listed.rows).pick();
            !matches!(picks, Chart::Table | Chart::Figure)
        });
        self.beside = suits.then_some(width);
    }

    fn make(&self, cx: &gpui::App) -> Option<Shown> {
        let grid = self.grid.read(cx);
        let columns: Vec<Box<str>> = grid
            .columns()?
            .iter()
            .map(|column| column.name.clone()) // the chart outlives the page
            .collect();
        let rows = grid.leading(MOST);
        let more = grid
            .row_count()
            .is_none_or(|all| all > u64::try_from(rows.len()).unwrap_or(u64::MAX));
        let listed = Rc::new(Listed::new(columns, rows));
        let read = Rows::new(&listed.columns, &listed.rows);
        // Another query's rows may not suit what was picked for the last.
        let chart = self
            .picked
            .filter(|chart| *chart == Chart::Table || read.fits(*chart))
            .unwrap_or_else(|| read.pick());
        let drawn = Drawn::of(&listed.columns, &listed.rows, &Look::of(chart), None);
        Some(Shown {
            listed,
            drawn,
            more,
        })
    }

    fn pick(&mut self, chart: Chart, cx: &mut Context<Self>) {
        self.picked = Some(chart);
        self.shown = None;
        cx.notify();
    }

    /// For a question made of its rows: a name, where they are one figure by
    /// one thing ("Orders by country"), and how they are drawn: as picked,
    /// else as suits them.
    pub fn to_keep(&self, cx: &gpui::App) -> (String, Look) {
        self.make(cx)
            .map_or_else(Default::default, |Shown { listed, drawn, .. }| {
                let read = Rows::new(&listed.columns, &listed.rows);
                let name = read.names_itself().unwrap_or_default();
                (name, Look::of(drawn.chart()))
            })
    }
}

impl Render for QueryChart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.shown.is_none() {
            self.shown = self.make(cx);
        }
        let palette = theme::palette(cx);
        let page = div()
            .id("query-chart")
            .size_full()
            .body()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text));
        let Some(shown) = &self.shown else {
            // Running, failed, or nothing to draw: the grid says which.
            // An entity handle is a cheap reference.
            return page.child(self.grid.clone());
        };
        let count = u64::try_from(shown.listed.rows.len()).unwrap_or(u64::MAX);
        if count == 0 {
            return page
                .p(px(PAGE))
                .text_color(rgb(palette.muted))
                .child("No rows to draw.");
        }
        let now = shown.drawn.chart();
        let choices = charts::likely(&shown.listed, now)
            .into_iter()
            .map(|chart| (chart, chart.name(), None));
        // Shared words: a cheap reference.
        let headline = shown.drawn.headline.clone().unwrap_or_default();
        let drawn = shown.drawn.view("query-chart", CHART, None, palette);
        page.overflow_y_scroll().child(
            div()
                .px(px(PAGE))
                .py(px(S3))
                .flex()
                .flex_col()
                .gap(px(S3))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .figure()
                                .tabular()
                                .child(headline),
                        )
                        .child(segmented(
                            palette,
                            "query-chart-switch",
                            choices,
                            now,
                            cx,
                            |view: &mut Self, chart, _, cx| view.pick(chart, cx),
                        )),
                )
                .child(drawn.unwrap_or_else(|| {
                    div()
                        .h(px(CHART + S6 * 2.))
                        .child(charts::table(
                            "query-chart",
                            &shown.listed,
                            &Ways::default(),
                            palette,
                        ))
                        .into_any_element()
                }))
                .children(shown.more.then(|| {
                    div()
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(SharedString::from(format!(
                            "Drawn from the first {}; there are more.",
                            units::count(count, "row", "rows")
                        )))
                })),
        )
    }
}
