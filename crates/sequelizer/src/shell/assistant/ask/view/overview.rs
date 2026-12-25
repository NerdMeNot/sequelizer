//! A table's overview, drawn: its size and time span as a headline, rows
//! a month as a quiet column chart, each breakdown as bars, the columns
//! often left empty in a line, and the questions it suggests next.

use gpui::{
    Div, ParentElement, SharedString, Styled, WeakEntity, div, prelude::*, px, relative, rgb,
};
use sequelizer_context::ask::overview::{Group, Overview};

use crate::shell::assistant::Assistant;
use crate::shell::assistant::ask::Profiled;
use crate::theme::Palette;
use crate::theme::size::{HAIR, RADIUS, RADIUS_SMALL, S1, S2, S3};
use crate::theme::ty::Type;
use crate::units::{fraction, grouped, month_name, percent};

/// How tall the months' chart is.
const CHART: f32 = 44.;

/// The overview card and the questions after it.
pub(super) fn overview_view(
    this: &WeakEntity<Assistant>,
    key: usize,
    profiled: &Profiled,
    palette: &Palette,
) -> Div {
    let overview = &profiled.overview;
    let rows = overview.rows.unwrap_or(0);
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            super::card::card(palette)
                .p(px(S3))
                .gap(px(S3))
                .child(headline(overview, palette))
                .when(overview.months.len() > 1, |d| {
                    d.child(months(overview, palette))
                })
                .children(
                    overview
                        .groups
                        .iter()
                        .map(|group| breakdown(group, rows, palette)),
                )
                .children(gaps(overview, palette))
                .when(!profiled.related.is_empty(), |d| {
                    d.child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(format!("Linked to: {}", profiled.related.join(" · "))),
                    )
                }),
        )
        .when(!profiled.next.is_empty(), |d| {
            d.child(next(this, key, &profiled.next, palette))
        })
}

fn headline(overview: &Overview, palette: &Palette) -> Div {
    let table = overview
        .table
        .as_ref()
        .map_or_else(String::new, |t| t.table.to_string());
    let rows = overview.rows.map_or_else(|| "—".to_owned(), grouped);
    let span = overview
        .time
        .as_ref()
        .map(|(column, first, last)| format!("{} – {} · by {column}", day(first), day(last)));
    let sample = overview
        .sample
        .map(|p| format!("Counted in a {p} % sample of the table"));
    div()
        .flex()
        .flex_col()
        .gap(px(HAIR))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(S2))
                .child(div().title().semibold().tabular().child(rows))
                .child(
                    div()
                        .text_color(rgb(palette.muted))
                        .child(format!("rows in {table}")),
                ),
        )
        .children(span.map(|s| div().caption().text_color(rgb(palette.muted)).child(s)))
        .children(sample.map(|s| div().caption().text_color(rgb(palette.warning)).child(s)))
}

/// Rows a month, oldest on the left; the newest month, not yet over, is
/// drawn fainter.
fn months(overview: &Overview, palette: &Palette) -> Div {
    let most = overview.months.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let last = overview.months.len().saturating_sub(1);
    let label = |at: usize| {
        overview
            .months
            .get(at)
            .map_or_else(String::new, |(month, _)| month_said(month))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(
            div()
                .flex()
                .justify_between()
                .caption()
                .text_color(rgb(palette.muted))
                .child("Rows a month")
                .child(div().tabular().child(format!("most {}", grouped(most)))),
        )
        .child(
            div()
                .h(px(CHART))
                .flex()
                .items_end()
                .gap(px(HAIR))
                .children(overview.months.iter().enumerate().map(|(at, (_, n))| {
                    let height = fraction(*n, most).max(0.03);
                    div()
                        .flex_1()
                        .h(relative(height))
                        .rounded_t(px(RADIUS_SMALL))
                        .bg(rgb(palette.accent))
                        .when(at == last, |d| d.opacity(0.4))
                })),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .caption()
                .text_color(rgb(palette.muted))
                .child(label(0))
                .child(label(last)),
        )
}

/// A breakdown's values as bars, each against all the rows.
fn breakdown(group: &Group, rows: u64, palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .child(format!("By {}", group.column.replace('_', " "))),
        )
        .children(group.values.iter().map(|(value, n)| {
            let share = fraction(*n, rows);
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .small()
                .child(div().w(relative(0.3)).truncate().child(value.to_string()))
                .child(
                    div()
                        .flex_1()
                        .h(px(8.))
                        .rounded(px(RADIUS_SMALL))
                        .bg(rgb(palette.input))
                        .child(
                            div()
                                .h_full()
                                .w(relative(share.max(0.01)))
                                .rounded(px(RADIUS_SMALL))
                                .bg(rgb(palette.accent)),
                        ),
                )
                .child(
                    div()
                        .w(px(52.))
                        .text_right()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(percent(share)),
                )
        }))
        .when(group.more, |d| {
            d.child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("and more values"),
            )
        })
}

/// The columns empty in at least one row in twenty.
fn gaps(overview: &Overview, palette: &Palette) -> Option<Div> {
    let mut gaps: Vec<&(Box<str>, f32)> =
        overview.empty.iter().filter(|(_, s)| *s >= 0.05).collect();
    if gaps.is_empty() {
        return None;
    }
    gaps.sort_by(|a, b| b.1.total_cmp(&a.1));
    let said: Vec<String> = gaps
        .iter()
        .take(5)
        .map(|(column, share)| format!("{column} {}", percent(*share)))
        .collect();
    Some(
        div()
            .caption()
            .text_color(rgb(palette.muted))
            .child(format!("Often empty: {}", said.join(" · "))),
    )
}

/// The questions an overview suggests, each asked when pressed.
fn next(this: &WeakEntity<Assistant>, key: usize, next: &[Box<str>], palette: &Palette) -> Div {
    div()
        .flex()
        .flex_wrap()
        .gap(px(S1))
        .children(next.iter().enumerate().map(|(at, question)| {
            let this = this.clone();
            // Owned by the handler, which outlives this frame.
            let asked: SharedString = question.to_string().into();
            div()
                .id(("overview-next", key * 10 + at))
                .px(px(S2))
                .py(px(HAIR))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .small()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .child(asked.clone())
                .on_click(move |_, _, cx| {
                    this.update(cx, |assistant, cx| {
                        assistant.ask(&asked, cx);
                    })
                    .ok();
                })
        }))
}

/// `2026-11-03` as "3 Nov 2026".
fn day(date: &str) -> String {
    let mut parts = date.splitn(3, '-');
    match (
        parts.next(),
        parts.next().and_then(|m| m.parse::<i64>().ok()),
        parts.next(),
    ) {
        (Some(year), Some(month), Some(day)) => {
            format!(
                "{} {} {year}",
                day.trim_start_matches('0'),
                month_name(month)
            )
        }
        _ => date.to_owned(),
    }
}

/// `2026-11` as "Nov 2026".
fn month_said(month: &str) -> String {
    match month.split_once('-') {
        Some((year, m)) => m.parse::<i64>().map_or_else(
            |_| month.to_owned(),
            |m| format!("{} {year}", month_name(m)),
        ),
        None => month.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_said_as_people_say_them() {
        assert_eq!(day("2026-11-03"), "3 Nov 2026");
        assert_eq!(day("soon"), "soon");
        assert_eq!(month_said("2024-01"), "Jan 2024");
    }
}
