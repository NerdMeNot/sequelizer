//! A table's Profile, as the `2b Profile` board draws it: how many rows
//! and how much disk, then what is in each column, from the planner's
//! statistics alone (`pg_stats`): its commonest values as bars, how its
//! numbers or times spread as a histogram, and a list of every column's
//! nulls, distinct values and width. No table row is read.
//!
//! The statistics are read once, the first time the tab is shown, in one
//! round trip ([`crate::db::Connection::profile`]), and again on Refresh.
//! Bringing them up to date is ANALYZE, run in Query: the screen says
//! how old they are, and never offers to run it.

use gpui::{AnyElement, Div, IntoElement, ParentElement, Styled, Task, div, prelude::*, px, rgb};
use sequelizer_engine::profile::{ColumnProfile, Histogram, Profile, Spread};
use sequelizer_engine::{Capabilities, Dialect};
use sequelizer_engine::{Distinct, Shape, TableDetails};

use super::flat::{card, code, fixed, flat_table, grow, right, words};
use crate::theme::Palette;
use crate::theme::size::{CARD_HEAD, HAIR, RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::units;

/// Where the table's statistics are.
pub(super) enum Profiled {
    /// Not asked for: the tab hasn't been shown.
    NotRead,
    /// Kept so the read isn't dropped; replaced when it answers.
    Reading {
        _task: Task<()>,
    },
    Ready(Box<Profile>),
    Failed(Box<str>),
}

/// How many columns get a chart; the list has them all.
const CHARTS: usize = 4;
/// A histogram's bars.
const BINS: usize = 32;
/// The commonest values a bar chart shows.
const VALUES: usize = 8;

/// The Profile tab's cards, for a table whose details are read.
pub(super) fn cards(
    profiled: &Profiled,
    details: &TableDetails,
    can: &Capabilities,
    now: u64,
    palette: &Palette,
) -> Vec<AnyElement> {
    let ready = match profiled {
        Profiled::Ready(profile) => Some(&**profile),
        Profiled::NotRead | Profiled::Reading { .. } | Profiled::Failed(_) => None,
    };
    // A lake keeps few statistics: its rows are looked at instead.
    let kept = can.cheap_row_estimates && can.vacuum;
    let facts = facts(figures(details, ready, (kept, can.dialect), now), palette);
    let profile = match profiled {
        Profiled::Ready(profile) => profile,
        Profiled::NotRead | Profiled::Reading { .. } => {
            return vec![facts, note("Reading the statistics…", palette)];
        }
        Profiled::Failed(reason) => {
            return vec![
                facts,
                note(&format!("Couldn’t read the statistics: {reason}"), palette),
            ];
        }
    };
    if profile.columns.is_empty() {
        let why = if kept && details.about.analyzed.is_none() {
            "The table has never been analysed, so there are no statistics to show. \
             ANALYZE runs by itself once enough rows change; ANALYZE in Query does it now."
        } else if kept {
            "No column’s statistics can be read: pg_stats shows only the columns this login \
             may SELECT."
        } else {
            "It has no rows to look at yet."
        };
        return vec![facts, note(why, palette)];
    }
    let charts: Vec<AnyElement> = profile
        .columns
        .iter()
        .filter_map(|column| chart(column, kept, palette))
        .take(CHARTS)
        .collect();
    let grid = (!charts.is_empty()).then(|| {
        div()
            .flex()
            .flex_wrap()
            .gap(px(S4))
            .children(
                charts
                    .into_iter()
                    .map(|c| div().flex_grow(1.).flex_basis(px(420.)).min_w_0().child(c)),
            )
            .into_any_element()
    });
    let analysed = details
        .about
        .analyzed
        .map_or_else(|| "never".to_owned(), |a| units::ago(now, seconds(a.at)));
    [facts]
        .into_iter()
        .chain(grid)
        .chain([
            list(profile, palette),
            if kept {
                footnote(&analysed, profile.columns.len(), details, palette)
            } else {
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Worked out from about 200,000 of its rows, or all of them where it has fewer.")
                    .into_any_element()
            },
        ])
        .collect()
}

/// Rows, disk, dead rows and row width: each its name, its figure, and
/// where that is from.
fn figures(
    details: &TableDetails,
    profile: Option<&Profile>,
    (kept, dialect): (bool, Dialect),
    now: u64,
) -> Vec<(&'static str, String, String)> {
    let about = &details.about;
    let analysed = about.analyzed.map_or_else(
        || {
            if kept {
                "never analysed"
            } else {
                "as its catalog says"
            }
            .to_owned()
        },
        |a| format!("estimate · analysed {}", units::ago(now, seconds(a.at))),
    );
    let total = about.heap_bytes + about.index_bytes + about.toast_bytes;
    let dead = match (about.dead_rows, about.live_rows) {
        (Some(dead), Some(live)) if dead > 0 && dead + live > 0 => {
            units::percent(units::fraction(dead, dead + live))
        }
        (Some(_), Some(_)) => "0 %".to_owned(),
        _ => "—".to_owned(),
    };
    let vacuumed = about.vacuumed.map_or_else(
        || "never vacuumed".to_owned(),
        |v| format!("vacuumed {}", units::ago(now, seconds(v.at))),
    );
    let width: u64 = profile.map_or(0, |p| p.columns.iter().map(|c| u64::from(c.width)).sum());
    let figures = [
        (
            "Rows",
            about
                .rows
                .map_or_else(|| "—".to_owned(), units::approx_rows),
            analysed,
        ),
        (
            if kept { "On disk" } else { "In storage" },
            if about.shape == Shape::Foreign {
                "—".to_owned()
            } else {
                units::bytes(total)
            },
            {
                let (heap, indexes) = (about.heap_bytes, about.index_bytes);
                let (heap, indexes) = (units::bytes(heap), units::bytes(indexes));
                match dialect {
                    Dialect::DuckDb => "in files, compressed".to_owned(),
                    Dialect::Postgres => {
                        let toast = units::bytes(about.toast_bytes);
                        format!("table {heap} · indexes {indexes} · TOAST {toast}")
                    }
                    _ => format!("table {heap} · indexes {indexes}"),
                }
            },
        ),
        ("Dead rows", dead, vacuumed),
        (
            "Row width",
            if width == 0 {
                "—".to_owned()
            } else {
                format!("{width} B")
            },
            match dialect {
                Dialect::Postgres => "average, from pg_stats",
                Dialect::DuckDb => "average, not compressed",
                _ => "average",
            }
            .to_owned(),
        ),
    ];
    // Deleted rows and what is done about them are on Files there.
    figures
        .into_iter()
        .filter(|(label, ..)| kept || *label != "Dead rows")
        .collect()
}

/// Those figures, across.
fn facts(figures: Vec<(&'static str, String, String)>, palette: &Palette) -> AnyElement {
    let count = figures.len();
    card(palette)
        .flex()
        .children(
            figures
                .into_iter()
                .enumerate()
                .map(|(i, (label, value, note))| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(S4))
                        .py(px(S3))
                        .flex()
                        .flex_col()
                        .gap(px(HAIR))
                        .when(i + 1 < count, |d| {
                            d.border_r_1().border_color(rgb(palette.border))
                        })
                        .child(
                            div()
                                .small()
                                .semibold()
                                .text_color(rgb(palette.muted))
                                .child(label),
                        )
                        .child(
                            div()
                                .figure()
                                .tabular()
                                .text_color(rgb(palette.work_text))
                                .child(value),
                        )
                        .child(div().small().text_color(rgb(palette.muted)).child(note))
                }),
        )
        .into_any_element()
}

/// What the chart for a column shows: its commonest values when they
/// cover most rows, otherwise how its numbers or times spread.
#[derive(Debug, PartialEq)]
enum Chart<'a> {
    Values(&'a [(Box<str>, f32)]),
    Spread { histogram: Histogram, times: bool },
}

fn pick(column: &ColumnProfile) -> Option<Chart<'_>> {
    // A key's numbers are all different and evenly spread: nothing to
    // chart. Times are worth seeing however unique.
    let unique = matches!(column.distinct, Some(Distinct::Share(share)) if share >= 0.99);
    if unique && !matches!(column.spread, Spread::Times(_)) {
        return None;
    }
    if column.common.len() >= 2 && column.common_share() >= 0.5 {
        let shown = column.common.len().min(VALUES);
        return column.common.get(..shown).map(Chart::Values);
    }
    let (bounds, times) = match &column.spread {
        Spread::Numbers(bounds) => (bounds, false),
        Spread::Times(bounds) => (bounds, true),
        Spread::None | Spread::Ordered { .. } => return None,
    };
    Histogram::from_bounds(bounds, BINS).map(|histogram| Chart::Spread { histogram, times })
}

fn chart(column: &ColumnProfile, kept: bool, palette: &Palette) -> Option<AnyElement> {
    let body = match pick(column)? {
        Chart::Values(values) => values_chart(column, values, palette),
        Chart::Spread { histogram, times } => histogram_chart(&histogram, times, palette),
    };
    Some(
        card(palette)
            .child(
                div()
                    .h(px(CARD_HEAD + 8.))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(S2))
                            .child(
                                div()
                                    .body()
                                    .mono()
                                    .semibold()
                                    .child(column.name.to_string()),
                            )
                            .child(
                                div()
                                    .caption()
                                    .mono()
                                    .text_color(rgb(palette.muted))
                                    .child(column.type_name.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .caption()
                            .mono()
                            .text_color(rgb(palette.muted))
                            .child(if kept { "pg_stats" } else { "" }),
                    ),
            )
            .child(body)
            .into_any_element(),
    )
}

/// The share of rows with a value that isn't one of those `shown`.
fn left_over(column: &ColumnProfile, shown: &[(Box<str>, f32)]) -> f32 {
    let drawn: f32 = shown.iter().map(|(_, share)| share).sum();
    (1. - drawn - column.null_fraction).max(0.)
}

/// The commonest values, a bar each, and what share of rows the rest
/// and the nulls hold.
fn values_chart(column: &ColumnProfile, values: &[(Box<str>, f32)], palette: &Palette) -> Div {
    let most = values.iter().map(|(_, s)| *s).fold(0., f32::max);
    let rest = left_over(column, values);
    let bars = values.iter().map(|(value, share)| {
        div()
            .h(px(22.))
            .flex()
            .items_center()
            .gap(px(S3))
            .child(
                div()
                    .w(px(120.))
                    .flex_none()
                    .mono()
                    .truncate()
                    .child(value.to_string()),
            )
            .child(
                div().flex_1().h(px(10.)).child(
                    div()
                        .h_full()
                        .w(gpui::relative(if most > 0. { share / most } else { 0. }))
                        .min_w(px(2.))
                        .rounded_r(px(RADIUS_SMALL))
                        .bg(rgb(palette.chart[0])),
                ),
            )
            .child(
                div()
                    .w(px(52.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(units::percent(*share)),
            )
    });
    div()
        .px(px(S4))
        .pb(px(S3))
        .flex()
        .flex_col()
        .gap(px(HAIR))
        .children(bars)
        .child(
            div()
                .pt(px(S1))
                .caption()
                .text_color(rgb(palette.muted))
                .child(format!(
                    "Other values {} · NULL {}",
                    units::percent(rest),
                    units::percent(column.null_fraction)
                )),
        )
}

/// Bars from low to high, the range under them, and the median.
fn histogram_chart(histogram: &Histogram, times: bool, palette: &Palette) -> Div {
    let tallest = histogram.tallest();
    let label = |value: f64| {
        if times { date(value) } else { number(value) }
    };
    let bars = histogram.bins.iter().map(|share| {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a bar's height needs no more than f32"
        )]
        let height = if tallest > 0. {
            (share / tallest) as f32
        } else {
            0.
        };
        div().flex_1().h_full().flex().items_end().child(
            div()
                .w_full()
                .h(gpui::relative(height))
                .min_h(px(1.))
                .rounded_t(px(RADIUS_SMALL))
                .bg(rgb(palette.chart[1])),
        )
    });
    let tail = (histogram.above > 0.).then(|| {
        format!(
            " · {} above {}, not drawn",
            share(histogram.above),
            label(histogram.high)
        )
    });
    div()
        .px(px(S4))
        .pb(px(S3))
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(div().h(px(96.)).flex().gap(px(1.)).children(bars))
        .child(
            div()
                .flex()
                .justify_between()
                .caption()
                .mono()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(label(histogram.low))
                .child(label(histogram.high)),
        )
        .child(
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .child(format!(
                    "Median {}{}",
                    label(histogram.median),
                    tail.unwrap_or_default()
                )),
        )
}

/// Every column: type, nulls, distinct values, width, commonest values.
fn list(profile: &Profile, palette: &Palette) -> AnyElement {
    let cols = [
        grow("Column"),
        fixed("Type", 200.),
        right("NULL", 80.),
        right("Distinct", 110.),
        right("Width", 64.),
        fixed("Commonest", 260.),
    ];
    let rows = profile
        .columns
        .iter()
        .map(|c| {
            let commonest = c
                .common
                .iter()
                .take(3)
                .map(|(value, _)| &**value)
                .collect::<Vec<_>>()
                .join(", ");
            vec![
                code(c.name.to_string(), palette.work_text),
                code(c.type_name.to_string(), palette.muted),
                words(nulls(c.null_fraction), palette.work_text),
                words(
                    c.distinct.map_or_else(|| "—".to_owned(), distinct),
                    palette.work_text,
                ),
                words(format!("{} B", c.width), palette.muted),
                code(
                    if commonest.is_empty() {
                        "—".to_owned()
                    } else {
                        commonest
                    },
                    palette.muted,
                ),
            ]
        })
        .collect();
    flat_table(&cols, rows, None, palette)
}

fn footnote(analysed: &str, shown: usize, details: &TableDetails, palette: &Palette) -> AnyElement {
    let hidden = details.columns.len().saturating_sub(shown);
    let hidden = if hidden > 0 {
        format!(
            " {} not shown: never analysed, or not readable by this login.",
            units::count(
                u64::try_from(hidden).unwrap_or(0),
                "column is",
                "columns are"
            )
        )
    } else {
        String::new()
    };
    div()
        .caption()
        .text_color(rgb(palette.muted))
        .child(format!(
            "Everything on this tab is from pg_stats (last ANALYZE {analysed}) unless it says \
             otherwise; no table rows were read. pg_stats shows only columns this login can \
             SELECT.{hidden}"
        ))
        .into_any_element()
}

fn note(text: &str, palette: &Palette) -> AnyElement {
    card(palette)
        .p(px(S4))
        .body()
        .text_color(rgb(palette.muted))
        .child(text.to_owned())
        .into_any_element()
}

fn nulls(share: f32) -> String {
    if share <= 0. {
        "never".to_owned()
    } else {
        units::percent(share)
    }
}

fn distinct(value: Distinct) -> String {
    match value {
        Distinct::Count(n) => units::compact(whole(n)),
        Distinct::Share(share) if share >= 0.99 => "unique".to_owned(),
        Distinct::Share(share) => format!("{} of rows", units::percent(share)),
    }
}

fn share(share: f64) -> String {
    let p = share * 100.;
    if p < 10. {
        format!("{p:.1} %")
    } else {
        format!("{p:.0} %")
    }
}

/// A value on a histogram's axis: whole when it is large, else two
/// significant decimals.
fn number(value: f64) -> String {
    if value.abs() >= 1000. {
        let rounded = whole(value.abs());
        let sign = if value < 0. { "−" } else { "" };
        format!("{sign}{}", units::grouped(rounded))
    } else if value.fract() == 0. {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

/// Seconds since 1970 as a calendar date, "2026-03-14" (UTC: a day is
/// what a histogram of a year needs).
fn date(epoch: f64) -> String {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "floored days since 1970 fit an i64 for any real date"
    )]
    let days = (epoch / 86_400.).floor() as i64;
    let (year, month, day) = units::civil(days);
    format!("{year:04}-{month:02}-{day:02}")
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0 and rounded; a saturating cast is the point"
)]
pub(super) fn whole(value: f64) -> u64 {
    if value.is_finite() {
        value.max(0.).round() as u64
    } else {
        0
    }
}

fn seconds(at: std::time::SystemTime) -> u64 {
    at.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(common: &[(&str, f32)], spread: Spread, distinct: Option<Distinct>) -> ColumnProfile {
        ColumnProfile {
            name: "c".into(),
            type_name: "text".into(),
            null_fraction: 0.,
            distinct,
            width: 8,
            common: common.iter().map(|(v, s)| ((*v).into(), *s)).collect(),
            spread,
        }
    }

    #[test]
    fn values_not_drawn_count_as_others() {
        // Twelve months, evenly: eight are drawn, four are not.
        let names: Vec<String> = (1..=12).map(|month| month.to_string()).collect();
        let common: Vec<(&str, f32)> = names.iter().map(|n| (n.as_str(), 1. / 12.)).collect();
        let month = column(&common, Spread::None, Some(Distinct::Count(12.)));
        let Some(Chart::Values(shown)) = pick(&month) else {
            panic!("months are charted by value");
        };
        assert_eq!(shown.len(), VALUES);
        assert!((left_over(&month, shown) - 4. / 12.).abs() < 1e-4);
    }

    #[test]
    fn a_column_of_few_values_charts_them_and_a_key_charts_nothing() {
        let status = column(
            &[("shipped", 0.43), ("paid", 0.28), ("cancelled", 0.14)],
            Spread::None,
            Some(Distinct::Count(4.)),
        );
        assert!(matches!(pick(&status), Some(Chart::Values(v)) if v.len() == 3));
        let id = column(
            &[],
            Spread::Numbers(vec![1., 50., 100.]),
            Some(Distinct::Share(1.)),
        );
        assert_eq!(pick(&id), None);
        let at = column(
            &[],
            Spread::Times(vec![1.7e9, 1.8e9]),
            Some(Distinct::Share(1.)),
        );
        assert!(matches!(pick(&at), Some(Chart::Spread { times: true, .. })));
    }

    #[test]
    fn a_spread_of_numbers_or_times_charts_a_histogram() {
        let cents = column(
            &[("100", 0.01)],
            Spread::Numbers((0..=100).map(f64::from).collect()),
            Some(Distinct::Share(0.3)),
        );
        assert!(matches!(
            pick(&cents),
            Some(Chart::Spread { times: false, .. })
        ));
        let placed = column(&[], Spread::Times(vec![1.7e9, 1.75e9, 1.8e9]), None);
        assert!(matches!(
            pick(&placed),
            Some(Chart::Spread { times: true, .. })
        ));
        let names = column(
            &[],
            Spread::Ordered {
                first: "a".into(),
                last: "z".into(),
            },
            None,
        );
        assert_eq!(pick(&names), None);
    }

    #[test]
    fn axis_labels_read_as_people_write_them() {
        assert_eq!(date(0.), "1970-01-01");
        assert_eq!(date(1_773_446_400.), "2026-03-14");
        assert_eq!(date(-86_400.), "1969-12-31");
        assert_eq!(number(40_123.4), "40,123");
        assert_eq!(number(-2_500.), "−2,500");
        assert_eq!(number(12.), "12");
        assert_eq!(number(0.126), "0.13");
        assert_eq!(nulls(0.), "never");
        assert_eq!(distinct(Distinct::Share(1.)), "unique");
        assert_eq!(distinct(Distinct::Count(7.)), "7");
    }
}
