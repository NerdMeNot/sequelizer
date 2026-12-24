//! The Map (U1): how much of the database is understood, area by area,
//! each table a tile at its level; what answers keep guessing; what waits
//! for review; and what to do next, weakest first.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, Context, Div, ParentElement, SharedString, Styled, div, prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_context::atlas::{Area, Level};

use super::data::{Pile, Ready, day};
use super::{AtlasView, Page, heading, level_style, tint};
use crate::theme::size::{RADIUS, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind};

/// A table's tile.
const TILE: f32 = 18.;
/// An area card's width.
const AREA: f32 = 232.;
/// The right-hand column's width.
const SIDE: f32 = 320.;

impl AtlasView {
    pub(super) fn map(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let percent = ready.understanding.percent;
        // What the AI guesses says nothing while it is off.
        let guessing = if self.ai_on(cx) {
            ready.guesses.len()
        } else {
            0
        };
        let title = match guessing {
            0 => format!("{percent}% understood"),
            1 => format!("{percent}% understood · 1 thing the AI keeps guessing"),
            n => format!("{percent}% understood · {n} things the AI keeps guessing"),
        };
        div()
            .id("atlas-map")
            .size_full()
            .overflow_y_scroll()
            .px(px(S6))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().headline().tabular().child(title))
                    .child(
                        div()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(since(ready)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(S6))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(S3))
                            .child(legend(palette))
                            .child(
                                div().flex().flex_wrap().gap(px(S3)).children(
                                    ready
                                        .areas
                                        .iter()
                                        .enumerate()
                                        .map(|(at, area)| area_card(at, area, ready, cx)),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .w(px(SIDE))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(px(S4))
                            .child(self.next_card(ready, palette, cx))
                            .children(
                                self.ai_on(cx)
                                    .then(|| Self::guessing_card(ready, palette, cx)),
                            )
                            .child(Self::review_card(ready, palette, cx)),
                    ),
            )
            .into_any_element()
    }

    /// What to do next: teach the weakest area, build context for the
    /// weakest schema, try a question.
    fn next_card(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let teach = weakest(ready).map(|a| a.name.to_string());
        let schema = weakest_schema(ready);
        let ai = self.ai_on(cx);
        let build = schema.as_deref().filter(|_| ai).map(|s| {
            let tables = ready.catalog.as_ref().map_or(0, |c| {
                c.tables().iter().filter(|t| &*t.name.schema == s).count()
            });
            (s.to_owned(), tables)
        });
        side_card(palette)
            .child(heading("NEXT", palette))
            .children(teach.map(|name| {
                Button::new("atlas-teach", format!("Teach me about {name}"))
                    .kind(Kind::Primary)
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| {
                        let tables = view.ready().and_then(weakest).map(|a| a.tables.clone());
                        view.teach(tables, cx);
                    }))
            }))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Up to 10 short questions where answers guess most. Nothing is sent."),
            )
            .children(build.map(|(schema, tables)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        Button::new("atlas-build", format!("Build context with AI for {schema}"))
                            .render(palette)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.build.pick_schema(&schema);
                                view.show(Page::Build, cx);
                            })),
                    )
                    .child(
                        div()
                            .caption()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(format!(
                                "{tables} tables · you see the reads and cost before it starts"
                            )),
                    )
            }))
            .children(ai.then(|| {
                Button::new("atlas-try", "Try a question")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.show(Page::Try, cx)))
            }))
            .when_some(self.failed.as_ref(), |d, why| {
                d.child(
                    div()
                        .small()
                        .text_color(rgb(palette.danger))
                        .child(why.clone()),
                )
            })
    }

    /// What answers assumed most often, each with Answer.
    fn guessing_card(ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let rows = ready.guesses.iter().take(5).enumerate().map(|(at, guess)| {
            let table = guess.table.clone();
            div()
                .py(px(S1))
                .flex()
                .items_center()
                .gap(px(S2))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(guess.subject.to_string()))
                        .child(
                            div()
                                .caption()
                                .tabular()
                                .text_color(rgb(palette.muted))
                                .child(match guess.times {
                                    1 => "assumed in 1 answer".to_owned(),
                                    n => format!("assumed in {n} answers"),
                                }),
                        ),
                )
                .child(
                    Button::new(("atlas-guess", at), "Answer")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.teach(table.as_ref().map(|t| vec![t.clone()]), cx);
                        })),
                )
        });
        side_card(palette)
            .child(heading("THE AI KEEPS GUESSING", palette))
            .when(ready.guesses.is_empty(), |d| {
                d.child(div().small().text_color(rgb(palette.muted)).child(
                    "Nothing yet. When an answer assumes what a word or code means, it shows here.",
                ))
            })
            .children(rows)
    }

    /// How much waits for review, by kind.
    fn review_card(ready: &Ready, palette: &Palette, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let counts = Pile::ALL
            .iter()
            .skip(1)
            .filter_map(|&pile| {
                let n = ready.review.iter().filter(|i| pile.holds(i)).count();
                (n > 0).then(|| format!("{n} {}", pile.words().to_lowercase()))
            })
            .collect::<Vec<_>>()
            .join(" · ");
        side_card(palette)
            .id("atlas-review-card")
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover)))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .child(heading("TO REVIEW", palette))
                    .child(
                        div()
                            .title()
                            .tabular()
                            .text_color(rgb(if ready.review.is_empty() {
                                palette.muted
                            } else {
                                palette.accent
                            }))
                            .child(ready.review.len().to_string()),
                    ),
            )
            .child(
                div()
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(if counts.is_empty() {
                        "Nothing waits.".to_owned()
                    } else {
                        counts
                    }),
            )
            .on_click(cx.listener(|view, _, _, cx| view.show(Page::Review, cx)))
    }
}

/// "Up from 41% on Friday": the reading a week ago or the oldest since.
fn since(ready: &Ready) -> String {
    let today = day(SystemTime::now());
    let week = today.saturating_sub(7);
    let before = ready
        .readings
        .iter()
        .filter(|r| r.day < today)
        .filter(|r| r.day >= week)
        .min_by_key(|r| r.day);
    let tables = ready.catalog.as_ref().map_or(0, |c| c.len());
    let reviewed = format!("{tables} tables, weighted by how often they are used");
    match before {
        Some(r) if r.percent < ready.understanding.percent => {
            format!(
                "Up from {}% {} · {reviewed}",
                r.percent,
                weekday(r.day, today)
            )
        }
        Some(r) if r.percent > ready.understanding.percent => {
            format!(
                "Down from {}% {} · {reviewed}",
                r.percent,
                weekday(r.day, today)
            )
        }
        _ => reviewed,
    }
}

/// "on Friday", "yesterday".
fn weekday(day: u32, today: u32) -> String {
    const DAYS: [&str; 7] = [
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
    ];
    if today.saturating_sub(day) == 1 {
        return "yesterday".to_owned();
    }
    // 1970-01-01 was a Thursday.
    let name = usize::try_from(day % 7)
        .ok()
        .and_then(|d| DAYS.get(d))
        .copied()
        .unwrap_or("earlier");
    format!("on {name}")
}

/// The area least understood that isn't left out.
fn weakest(ready: &Ready) -> Option<&Area> {
    ready
        .areas
        .iter()
        .filter(|a| !a.left_out && !a.tables.is_empty())
        .min_by_key(|a| ready.understanding.of(&a.tables))
}

/// The schema whose tables are least understood, weighted.
fn weakest_schema(ready: &Ready) -> Option<String> {
    let catalog = ready.catalog.as_ref()?;
    let left = ready.left_out();
    let mut schemas: Vec<&str> = catalog
        .tables()
        .iter()
        .map(|t| &*t.name.schema)
        .filter(|s| !left.contains(s))
        .collect();
    schemas.dedup();
    schemas
        .into_iter()
        .min_by_key(|s| {
            let names: Vec<Name> = catalog
                .tables()
                .iter()
                .filter(|t| &*t.name.schema == *s)
                .map(|t| t.name.clone())
                .collect();
            ready.understanding.of(&names)
        })
        .map(str::to_owned)
}

fn side_card(palette: &Palette) -> Div {
    div()
        .p(px(S3))
        .flex()
        .flex_col()
        .gap(px(S2))
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
}

/// The levels' key.
fn legend(palette: &Palette) -> Div {
    let level = |level: Level| {
        let (fill, _) = level_style(level, palette);
        div()
            .flex()
            .items_center()
            .gap(px(S1))
            .child(div().size(px(10.)).rounded(px(2.)).bg(fill))
            .child(level.words())
    };
    div()
        .flex()
        .gap(px(S4))
        .caption()
        .text_color(rgb(palette.muted))
        .child(level(Level::Well))
        .child(level(Level::Partly))
        .child(level(Level::Guessed))
        .child(level(Level::Unknown))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S1))
                .child(
                    div()
                        .size(px(10.))
                        .rounded(px(2.))
                        .border_1()
                        .border_dashed()
                        .border_color(rgb(palette.muted)),
                )
                .child("Left out of answers"),
        )
}

/// One area: its name, how well it is understood, a tile per table.
fn area_card(at: usize, area: &Area, ready: &Ready, cx: &Context<AtlasView>) -> Div {
    let palette = theme::palette(cx);
    let percent = ready.understanding.of(&area.tables);
    let tiles = area.tables.iter().enumerate().map(|(i, name)| {
        let level = ready
            .understanding
            .table(name)
            .map_or(Level::Unknown, |t| t.level);
        let (fill, _) = level_style(level, palette);
        let name = name.clone();
        let tip = crate::ui::tip(format!("{name} · {}", level.words()), None);
        div()
            .id(SharedString::from(format!("tile-{at}-{i}")))
            .size(px(TILE))
            .rounded(px(RADIUS_SMALL))
            .cursor_pointer()
            .map(|d| {
                if area.left_out {
                    d.border_1()
                        .border_dashed()
                        .border_color(rgb(palette.muted))
                } else {
                    d.bg(fill)
                }
            })
            .hover(|s| s.border_1().border_color(rgb(palette.focus)))
            .tooltip(tip)
            .on_click(cx.listener(move |view, _, _, cx| view.open_table(&name, cx)))
    });
    div()
        .w(px(AREA))
        .p(px(S3))
        .flex()
        .flex_col()
        .gap(px(S2))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .when(area.left_out, |d| d.bg(tint(palette.muted, 0.04)))
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .gap(px(S2))
                .child(div().semibold().truncate().child(area.name.to_string()))
                .child(
                    div()
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(if area.left_out {
                            "left out".to_owned()
                        } else {
                            format!("{percent}%")
                        }),
                ),
        )
        .child(div().flex().flex_wrap().gap(px(3.)).children(tiles))
        .child(
            div()
                .caption()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(match area.tables.len() {
                    1 => "1 table".to_owned(),
                    n => format!("{n} tables"),
                }),
        )
}

/// Seconds since 1970, for "ago".
pub(super) fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
