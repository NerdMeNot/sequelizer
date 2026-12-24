//! One figure as it went, on a scale of true time: a moment nobody read
//! is a gap in the line, never a straight way across it.

use gpui::{Div, ParentElement, Styled, div, prelude::*, px, relative, rgb};
use sequelizer_engine::chart::axis::Axis;

use super::marks::{Stroke, faint, painted, ruled, scale_width, share};
use crate::theme::Palette;
use crate::theme::size::{S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::tip;
use crate::units::{clock, figure, fraction_of, px_of};

/// Read further apart than this, in seconds, two points aren't joined.
const APART: i64 = 45;
/// The slots the pointer is answered in: more than one a minute says
/// nothing more over an hour.
const SLOTS: usize = 60;

/// `points`: when, in seconds on this Mac's clock, oldest first, and how
/// much; `unit` follows each figure.
pub fn over_time(points: &[(i64, f64)], unit: &str, height: f32, palette: &Palette) -> Div {
    let up = Axis::of(points.iter().map(|(_, value)| *value).chain([0.]));
    let from = points.first().map_or(0, |(at, _)| *at);
    let to = points.last().map_or(0, |(at, _)| *at);
    let place = |at: i64| across(at, from, to);
    let runs = points
        .chunk_by(|(before, _), (after, _)| after - before <= APART)
        .map(|run| {
            let on = |(at, value): &(i64, f64)| (place(*at), share(up.place(*value)));
            run.iter().map(on).collect()
        })
        .collect();
    let stroke = Stroke {
        runs,
        color: palette.accent,
        under: Some((faint(palette.accent, 0x1a), 0.)),
        dashed: false,
    };
    let slots = (0..SLOTS).map(|slot| {
        let middle = (px_of(slot) + 0.5) / px_of(SLOTS);
        let nearest = points.iter().min_by(|a, b| {
            let far = |at: i64| (place(at) - middle).abs();
            far(a.0).total_cmp(&far(b.0))
        });
        div()
            .id(("moment", slot))
            .flex_1()
            .h_full()
            .children(nearest.map(|(at, value)| {
                let said = format!("{} {unit} at {}", figure(*value), clock(*at));
                div()
                    .id("read")
                    .size_full()
                    .hover(|s| s.bg(rgb(palette.stripe)))
                    .tooltip(tip(said, None))
            }))
    });
    div()
        .pl(px(scale_width(&up)))
        .pt(px(S2))
        .child(
            div()
                .relative()
                .h(px(height))
                .child(div().absolute().inset_0().flex().children(slots))
                .children(ruled(up, palette))
                .child(painted(vec![stroke])),
        )
        .child(
            div()
                .pt(px(S1))
                .flex()
                .justify_between()
                .caption()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(clock(from))
                // Closer than its minutes tell apart, it only repeats.
                .children((to - from >= 240).then(|| clock(from + (to - from) / 2)))
                .child(clock(to)),
        )
        .w(relative(1.))
}

/// Where `at` is on the way from `from` to `to`, 0 to 1.
fn across(at: i64, from: i64, to: i64) -> f32 {
    let secs = |span: i64| f64::from(i32::try_from(span).unwrap_or(i32::MAX));
    fraction_of(secs(at - from), secs((to - from).max(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_is_drawn_to_scale() {
        assert!((across(15, 10, 20) - 0.5).abs() < f32::EPSILON);
        assert!(
            across(10, 10, 10).abs() < f32::EPSILON,
            "one read is a start"
        );
    }
}
